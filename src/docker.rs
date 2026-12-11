//! Acesso ao Docker. O bollard precisa do tokio e o gpui tem seu próprio executor: toda chamada roda
//! num runtime tokio pequeno e devolve um future comum que a interface pode aguardar.

use std::{
    collections::{HashMap, HashSet},
    future::Future,
    sync::{LazyLock, Mutex},
    time::Duration,
};

use bollard::{
    Docker,
    errors::Error,
    models::{ContainerInspectResponse, ContainerStatsResponse, CreateImageInfo, EventMessage, PortSummaryTypeEnum},
    query_parameters::{
        CreateImageOptionsBuilder, EventsOptionsBuilder, ListContainersOptionsBuilder, ListImagesOptions,
        ListVolumesOptions, LogsOptionsBuilder, StatsOptionsBuilder,
    },
};
use futures_util::{StreamExt, future::join_all};
use tokio::sync::mpsc;

static RT: LazyLock<tokio::runtime::Runtime> = LazyLock::new(|| {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("failed to start tokio runtime")
});

/// Cliente guardado por host resolvido, para acompanhar mudanças de `docker context use` / DOCKER_HOST.
static DOCKER: Mutex<Option<(String, Docker)>> = Mutex::new(None);

/// Cliente do Docker, criado na primeira chamada e recriado se o host mudar.
fn client() -> Result<Docker, String> {
    // Mesma resolução da CLI: DOCKER_HOST e depois o contexto ativo (npipe/tcp; sem ssh/TLS).
    let host = bollard::context::resolve_host("npipe:////./pipe/docker_engine").map_err(|e| e.to_string())?;
    let mut cached = DOCKER.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((h, d)) = &*cached
        && *h == host
    {
        return Ok(d.clone());
    }
    let _guard = RT.enter();
    let d = Docker::connect_with_host(&host).map_err(|e| e.to_string())?;
    *cached = Some((host, d.clone()));
    Ok(d)
}

/// Executa `f` no runtime tokio; o future devolvido pode ser aguardado a partir do gpui.
pub fn run<T, Fut>(f: impl FnOnce(Docker) -> Fut) -> impl Future<Output = Result<T, String>>
where
    Fut: Future<Output = Result<T, Error>> + Send + 'static,
    T: Send + 'static,
{
    let handle = client().map(|docker| RT.spawn(f(docker)));
    async move { handle?.await.map_err(|e| e.to_string())?.map_err(|e| e.to_string()) }
}

/// Um container com o que a lista precisa. `cpu` e `mem` só existem enquanto ele roda.
pub struct Container {
    pub id: String,
    pub name: String,
    pub project: String,
    pub image: String,
    pub image_id: String,
    pub state: String,
    pub status: String,
    /// (porta no host, porta no container, é tcp)
    pub ports: Vec<(u16, u16, bool)>,
    pub volumes: Vec<String>,
    pub cpu: Option<f64>,
    pub mem: Option<u64>,
}

/// Uma imagem local (`created` em segundos Unix, `size` em bytes).
pub struct Image {
    pub id: String,
    pub tag: String,
    pub size: i64,
    pub created: i64,
}

/// Um volume Docker.
pub struct Volume {
    pub name: String,
    pub driver: String,
}

/// Foto do Docker num instante: tudo o que as três abas mostram.
pub struct Snapshot {
    pub containers: Vec<Container>,
    pub images: Vec<Image>,
    pub volumes: Vec<Volume>,
}

/// Lê containers, imagens e volumes e mede CPU/memória dos containers que estão rodando
/// (uma consulta por container, todas em paralelo).
pub async fn snapshot(d: Docker) -> Result<Snapshot, Error> {
    let opts = ListContainersOptionsBuilder::new().all(true).build();
    let list = d.list_containers(Some(opts)).await?;

    let mut containers: Vec<Container> = list
        .into_iter()
        .map(|c| {
            let labels = c.labels.unwrap_or_default();
            let mut ports: Vec<(u16, u16, bool)> = c
                .ports
                .unwrap_or_default()
                .iter()
                .filter_map(|p| {
                    let tcp = matches!(p.typ, Some(PortSummaryTypeEnum::TCP) | None);
                    Some((p.public_port?, p.private_port, tcp))
                })
                .collect();
            ports.sort_unstable();
            ports.dedup(); // o Docker lista cada porta duas vezes (IPv4 + IPv6)
            Container {
                id: c.id.unwrap_or_default(),
                name: c
                    .names
                    .and_then(|n| n.into_iter().next())
                    .map(|n| n.trim_start_matches('/').to_string())
                    .unwrap_or_default(),
                project: labels.get("com.docker.compose.project").cloned().unwrap_or_default(),
                image: c.image.unwrap_or_default(),
                image_id: c.image_id.unwrap_or_default(),
                state: c.state.map(|s| s.to_string()).unwrap_or_default(),
                status: c.status.unwrap_or_default(),
                ports,
                volumes: c
                    .mounts
                    .unwrap_or_default()
                    .into_iter()
                    .filter_map(|m| m.name)
                    .collect(),
                cpu: None,
                mem: None,
            }
        })
        .collect();
    containers.sort_by(|a, b| (&a.project, &a.name).cmp(&(&b.project, &b.name)));

    // ponytail: uma consulta de stats por container rodando a cada atualização; serve para dezenas, troque por
    // stats em streaming contínuo se você rodar centenas.
    let stats = join_all(containers.iter().filter(|c| c.state == "running").map(|c| {
        let d = d.clone();
        let id = c.id.clone();
        async move {
            let opts = StatsOptionsBuilder::new().stream(false).build();
            // Um container travado não pode atrasar a atualização inteira.
            let s = tokio::time::timeout(Duration::from_secs(5), d.stats(&id, Some(opts)).next()).await.ok()??.ok()?;
            Some((id, cpu_percent(&s), mem_used(&s)))
        }
    }))
    .await;
    for (id, cpu, mem) in stats.into_iter().flatten() {
        if let Some(c) = containers.iter_mut().find(|c| c.id == id) {
            c.cpu = cpu;
            c.mem = mem;
        }
    }

    // Só a lista de containers decide "offline"; falha em imagens/volumes apenas mostra a lista vazia.
    let mut images: Vec<Image> = d
        .list_images(None::<ListImagesOptions>)
        .await
        .unwrap_or_default()
        .into_iter()
        .map(|i| Image {
            tag: if i.repo_tags.is_empty() { "<none>".into() } else { i.repo_tags.join(", ") },
            id: i.id,
            size: i.size,
            created: i.created,
        })
        .collect();
    images.sort_by(|a, b| a.tag.cmp(&b.tag));

    let mut volumes: Vec<Volume> = d
        .list_volumes(None::<ListVolumesOptions>)
        .await
        .ok()
        .and_then(|r| r.volumes)
        .unwrap_or_default()
        .into_iter()
        .map(|v| Volume { name: v.name, driver: v.driver })
        .collect();
    volumes.sort_by(|a, b| a.name.cmp(&b.name));

    Ok(Snapshot { containers, images, volumes })
}

/// Mesma fórmula do `docker stats`.
fn cpu_percent(s: &ContainerStatsResponse) -> Option<f64> {
    let cur = s.cpu_stats.as_ref()?;
    let pre = s.precpu_stats.as_ref()?;
    let cpu = cur.cpu_usage.as_ref()?.total_usage? as f64 - pre.cpu_usage.as_ref()?.total_usage? as f64;
    let sys = cur.system_cpu_usage? as f64 - pre.system_cpu_usage.unwrap_or(0) as f64;
    if sys <= 0.0 || cpu < 0.0 {
        return Some(0.0);
    }
    Some(cpu / sys * cur.online_cpus.unwrap_or(1) as f64 * 100.0)
}

/// Igual ao `docker stats`: uso menos cache de páginas.
fn mem_used(s: &ContainerStatsResponse) -> Option<u64> {
    let m = s.memory_stats.as_ref()?;
    let cache = m.stats.as_ref().and_then(|st| st.get("inactive_file")).copied().unwrap_or(0);
    Some(m.usage?.saturating_sub(cache))
}

/// Envia as últimas 500 linhas de log e depois segue o stream, mandando só linhas inteiras (containers com TTY
/// entregam pedaços de bytes arbitrários). O canal fecha quando o container para.
/// Descartar o receptor encerra o stream.
pub fn follow_logs(id: String) -> mpsc::UnboundedReceiver<String> {
    let (tx, rx) = mpsc::unbounded_channel();
    let docker = match client() {
        Ok(d) => d,
        Err(e) => {
            let _ = tx.send(format!("[doca] {e}\n"));
            return rx;
        }
    };
    RT.spawn(async move {
        let opts = LogsOptionsBuilder::new().follow(true).stdout(true).stderr(true).tail("500").build();
        let mut stream = docker.logs(&id, Some(opts));
        let mut buf: Vec<u8> = Vec::new();
        loop {
            tokio::select! {
                _ = tx.closed() => return,
                item = stream.next() => match item {
                    Some(Ok(out)) => {
                        buf.extend_from_slice(out.as_ref());
                        if let Some(end) = take_lines(&mut buf) {
                            let _ = tx.send(end);
                        }
                    }
                    Some(Err(e)) => {
                        let _ = tx.send(format!("{}\n[doca] erro nos logs: {e}\n", String::from_utf8_lossy(&buf)));
                        return;
                    }
                    None => break,
                },
            }
        }
        if !buf.is_empty() {
            let _ = tx.send(format!("{}\n", String::from_utf8_lossy(&buf)));
        }
    });
    rx
}

/// Separa tudo até a última quebra de linha (ou 64 KB de uma linha que nunca termina).
fn take_lines(buf: &mut Vec<u8>) -> Option<String> {
    let cut = match buf.iter().rposition(|&b| b == b'\n') {
        Some(i) => i + 1,
        None if buf.len() > 64 * 1024 => buf.len(),
        None => return None,
    };
    let rest = buf.split_off(cut);
    let done = std::mem::replace(buf, rest);
    Some(String::from_utf8_lossy(&done).into_owned())
}

/// Inicia o engine local do Docker Desktop em segundo plano. Resolve para false quando não há
/// nada a iniciar: outro engine está configurado (contexto remoto/tcp) ou o Docker Desktop não está instalado.
pub fn start_engine() -> impl Future<Output = bool> {
    let job = RT.spawn_blocking(|| {
        use std::os::windows::process::CommandExt;
        use std::process::{Command, Stdio};
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let host = bollard::context::resolve_host("npipe:////./pipe/docker_engine").unwrap_or_default();
        if !host.starts_with("npipe://") {
            return false;
        }
        hide_dashboard_on_start();
        // `docker desktop start` (Docker Desktop 4.37+) inicia o engine sem abrir o painel.
        let cli = Command::new("docker")
            .args(["desktop", "start", "--detach"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .status();
        if cli.is_ok_and(|s| s.success()) {
            return true;
        }
        let exe = std::path::Path::new(&std::env::var("ProgramFiles").unwrap_or_else(|_| r"C:\Program Files".into()))
            .join(r"Docker\Docker\Docker Desktop.exe");
        exe.exists() && Command::new(exe).spawn().is_ok()
    });
    async move { job.await.unwrap_or(false) }
}

/// Para o Docker Desktop (e com ele todos os containers) via `docker desktop stop`.
pub fn stop_engine() -> impl Future<Output = Result<(), String>> {
    let job = RT.spawn_blocking(|| {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let host = bollard::context::resolve_host("npipe:////./pipe/docker_engine").unwrap_or_default();
        if !host.starts_with("npipe://") {
            return Err("Só dá para parar o Docker Desktop local.".to_string());
        }
        let out = std::process::Command::new("docker")
            .args(["desktop", "stop"])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .map_err(|e| format!("Não consegui rodar `docker desktop stop` (docker no PATH?): {e}"))?;
        if out.status.success() {
            Ok(())
        } else {
            Err(format!("`docker desktop stop` falhou: {}", String::from_utf8_lossy(&out.stderr).trim()))
        }
    });
    async move { job.await.unwrap_or_else(|e| Err(e.to_string())) }
}

/// O Docker Desktop abre uma janela ao iniciar: o painel, ou a tela de boas-vindas/login até ela ter sido
/// exibida uma vez. O doca só precisa do engine, então desliga as duas. O Docker Desktop lê essas opções
/// no próximo início, por isso elas são gravadas logo antes de iniciá-lo.
fn hide_dashboard_on_start() {
    let Ok(appdata) = std::env::var("APPDATA") else { return };
    let path = std::path::Path::new(&appdata).join(r"Docker\settings-store.json");
    let Ok(text) = std::fs::read_to_string(&path) else { return };
    if let Some(updated) = with_dashboard_hidden(&text) {
        let _ = std::fs::write(&path, updated);
    }
}

/// O JSON de configurações com as duas opções que abrem janela desligadas, mantendo todas as outras chaves;
/// None se já estiverem desligadas ou se o JSON for ilegível.
fn with_dashboard_hidden(json: &str) -> Option<String> {
    let mut settings: serde_json::Map<String, serde_json::Value> = serde_json::from_str(json).ok()?;
    let mut changed = false;
    for key in ["OpenUIOnStartupDisabled", "DisplayedOnboarding"] {
        if settings.get(key) != Some(&serde_json::Value::Bool(true)) {
            settings.insert(key.into(), true.into());
            changed = true;
        }
    }
    changed.then(|| serde_json::to_string_pretty(&settings).ok()).flatten()
}

/// Abre um shell interativo (bash se existir, senão sh) numa nova janela de console.
/// O future devolvido resolve para true se o shell falhou em até 3 s (ex.: a imagem não tem `sh`).
pub fn open_shell(id: &str) -> std::io::Result<impl Future<Output = bool> + use<>> {
    use std::os::windows::process::CommandExt;
    const CREATE_NEW_CONSOLE: u32 = 0x10;
    if id.is_empty() || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "id de container inválido"));
    }
    let mut child = std::process::Command::new("docker")
        .args(["exec", "-it", id, "sh", "-c", "command -v bash >/dev/null && exec bash || exec sh"])
        .creation_flags(CREATE_NEW_CONSOLE)
        .spawn()?;
    let started = std::time::Instant::now();
    let wait = RT.spawn_blocking(move || child.wait());
    Ok(async move { matches!(wait.await, Ok(Ok(s)) if !s.success()) && started.elapsed() < Duration::from_secs(3) })
}

/// Inicia ou para vários containers de uma vez; devolve o primeiro erro.
// ponytail: todos de uma vez, ignorando o depends_on do compose; use a ordem do `docker compose up` se isso causar problema.
pub async fn start_stop_all(d: Docker, ids: Vec<String>, start: bool) -> Result<(), Error> {
    let slow = d.with_timeout(Duration::from_secs(600));
    let results = join_all(ids.iter().map(|id| {
        let d = slow.clone();
        async move {
            if start { d.start_container(id, None).await.map(drop) } else { d.stop_container(id, None).await.map(drop) }
        }
    }))
    .await;
    results.into_iter().collect()
}

// ---------- detalhes ----------

/// Dados da aba Detalhes: `rows` são pares campo → valor; `sections` são listas com título.
pub struct Details {
    pub rows: Vec<(&'static str, String)>,
    pub sections: Vec<(&'static str, Vec<String>)>,
}

/// Faz o `docker inspect` do container e converte o resultado para `Details`.
pub async fn details(d: Docker, id: String) -> Result<Details, Error> {
    Ok(details_from(d.inspect_container(&id, None).await?))
}

/// Transforma a resposta do inspect em campos legíveis, já em português.
fn details_from(c: ContainerInspectResponse) -> Details {
    let config = c.config.unwrap_or_default();
    let host = c.host_config.unwrap_or_default();
    let state = c.state.unwrap_or_default();

    use bollard::models::ContainerStateStatusEnum as S;
    let mut status = match state.status {
        Some(S::RUNNING) => "rodando",
        Some(S::EXITED) => "parado",
        Some(S::PAUSED) => "pausado",
        Some(S::RESTARTING) => "reiniciando",
        Some(S::CREATED) => "criado",
        Some(S::DEAD) => "morto",
        Some(S::REMOVING) => "removendo",
        _ => "",
    }
    .to_string();
    if let Some(h) = state.health.and_then(|h| h.status) {
        status = format!("{status} · saúde: {h}");
    }
    if matches!(state.status, Some(S::EXITED | S::DEAD | S::RESTARTING)) {
        if let Some(code) = state.exit_code {
            status = format!("{status} · código de saída {code}");
        }
    }
    if state.oom_killed == Some(true) {
        status.push_str(" · morto por falta de memória (OOM)");
    }
    let restart = host
        .restart_policy
        .map(|r| {
            let name = r.name.map(|n| n.to_string()).unwrap_or_default();
            match r.maximum_retry_count {
                Some(n) if n > 0 => format!("{name} (máx. {n})"),
                _ => name,
            }
        })
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "no".into());
    let command = config
        .entrypoint
        .unwrap_or_default()
        .into_iter()
        .chain(config.cmd.unwrap_or_default())
        .map(|a| if a.contains(' ') { format!("\"{a}\"") } else { a })
        .collect::<Vec<_>>()
        .join(" ");

    let rows: Vec<(&'static str, String)> = vec![
        ("Nome", c.name.unwrap_or_default().trim_start_matches('/').to_string()),
        ("ID", c.id.unwrap_or_default().chars().take(12).collect()),
        ("Imagem", config.image.unwrap_or_default()),
        ("Estado", status),
        (
            "Iniciado em",
            state
                .started_at
                .filter(|t| !t.starts_with("0001-")) // nunca iniciado
                .map(|t| format!("{} UTC", t.chars().take(19).collect::<String>().replace('T', " ")))
                .unwrap_or_default(),
        ),
        ("Reinícios", c.restart_count.unwrap_or(0).to_string()),
        ("Política de restart", restart),
        ("Comando", command),
        ("Diretório", config.working_dir.unwrap_or_default()),
        ("Usuário", config.user.unwrap_or_default()),
    ]
    .into_iter()
    .filter(|(_, v)| !v.is_empty())
    .collect();

    let mut ports: Vec<String> = c
        .network_settings
        .as_ref()
        .and_then(|n| n.ports.clone())
        .unwrap_or_default()
        .into_iter()
        .map(|(inner, bindings)| {
            let hosts: Vec<String> = bindings
                .unwrap_or_default()
                .into_iter()
                .filter_map(|b| Some(format!("{}:{}", b.host_ip.filter(|ip| !ip.is_empty()).unwrap_or_else(|| "0.0.0.0".into()), b.host_port?)))
                .collect();
            if hosts.is_empty() { format!("{inner} (não publicada)") } else { format!("{} → {inner}", hosts.join(", ")) }
        })
        .collect();
    ports.sort();
    ports.dedup();

    let mounts = c
        .mounts
        .unwrap_or_default()
        .into_iter()
        .map(|m| {
            let source = m.name.or(m.source).unwrap_or_default();
            let kind = m.typ.map(|t| t.to_string()).unwrap_or_default();
            let ro = if m.rw == Some(false) { " (somente leitura)" } else { "" };
            format!("[{kind}] {source} → {}{ro}", m.destination.unwrap_or_default())
        })
        .collect();

    let mut networks: Vec<String> = c
        .network_settings
        .and_then(|n| n.networks)
        .unwrap_or_default()
        .into_iter()
        .map(|(name, e)| match e.ip_address.filter(|ip| !ip.is_empty()) {
            Some(ip) => format!("{name}: {ip}"),
            None => name,
        })
        .collect();
    networks.sort();

    let mut env = config.env.unwrap_or_default();
    env.sort();

    Details {
        rows,
        sections: vec![("Portas", ports), ("Volumes e mounts", mounts), ("Redes", networks), ("Variáveis de ambiente", env)],
    }
}

// ---------- eventos ----------

/// O que a interface precisa saber do stream de eventos.
pub enum DockerEvent {
    /// Algo mudou: atualizar.
    Changed,
    /// Um container morreu sozinho com código de saída diferente de zero.
    Crashed { id: String, name: String, exit_code: String },
    /// Um container sobre o qual notificamos foi removido: a notificação pode sair.
    Removed { id: String },
}

/// Acompanha `docker events`, reconectando a cada poucos segundos enquanto o engine está fora.
/// Descartar o receptor o encerra.
pub fn events() -> mpsc::UnboundedReceiver<DockerEvent> {
    let (tx, rx) = mpsc::unbounded_channel();
    RT.spawn(async move {
        let mut detector = CrashDetector::default();
        // Só eventos que mudam o que a interface mostra (exec_* e health checks disparam o tempo todo).
        let filters = HashMap::from([
            ("type", vec!["container", "image", "volume"]),
            (
                "event",
                vec![
                    "create", "start", "restart", "stop", "kill", "die", "oom", "pause", "unpause", "destroy", "rename",
                    "update", "pull", "delete", "tag", "untag", "import", "load", "prune", "mount", "unmount",
                ],
            ),
        ]);
        loop {
            if let Ok(d) = client() {
                let mut stream = d.events(Some(EventsOptionsBuilder::new().filters(&filters).build()));
                loop {
                    tokio::select! {
                        _ = tx.closed() => return,
                        item = stream.next() => match item {
                            Some(Ok(ev)) => {
                                if let Some(event) = detector.feed(&ev) {
                                    let _ = tx.send(event);
                                }
                                let _ = tx.send(DockerEvent::Changed);
                            }
                            _ => break,
                        },
                    }
                }
            }
            tokio::select! {
                _ = tx.closed() => return,
                _ = tokio::time::sleep(Duration::from_secs(3)) => {}
            }
        }
    });
    rx
}

/// Distingue uma queda (o container sai com erro por conta própria) de uma parada pedida.
/// O Docker emite `kill` antes de `die` em stop/restart/rm -f, então um `die` depois de um `kill` é esperado.
/// A marca vale até esse die ou o próximo start (uma parada graciosa pode levar minutos).
#[derive(Default)]
struct CrashDetector {
    killed: HashSet<String>,
    notified_at: HashMap<String, i64>,
}

impl CrashDetector {
    /// Processa um evento do Docker. Devolve `Some` quando há um crash a notificar
    /// ou um container removido (para retirar a notificação).
    fn feed(&mut self, ev: &EventMessage) -> Option<DockerEvent> {
        let actor = ev.actor.as_ref()?;
        let id = actor.id.clone()?;
        let attrs = actor.attributes.as_ref();
        let attr = |k: &str| attrs.and_then(|a| a.get(k)).cloned().unwrap_or_default();
        let now = ev.time.unwrap_or(0);
        match ev.action.as_deref()? {
            // HUP/USR1/USR2/WINCH são sinais de recarga: o processo continua rodando.
            "kill" if !matches!(attr("signal").as_str(), "1" | "10" | "12" | "28") => {
                self.killed.insert(id);
                None
            }
            "start" => {
                self.killed.remove(&id);
                None
            }
            "destroy" => {
                self.killed.remove(&id);
                self.notified_at.remove(&id).map(|_| DockerEvent::Removed { id })
            }
            "die" => {
                let expected = self.killed.remove(&id);
                let exit_code = attr("exitCode");
                if expected || exit_code.is_empty() || exit_code == "0" {
                    return None;
                }
                // Um crash em loop notifica uma vez por minuto, não a cada reinício.
                if self.notified_at.get(&id).is_some_and(|&t| now - t < 60) {
                    return None;
                }
                self.notified_at.insert(id.clone(), now);
                Some(DockerEvent::Crashed { id, name: attr("name"), exit_code })
            }
            _ => None,
        }
    }
}

// ---------- download ----------

/// Mensagens do download de imagem: progresso (fração de 0 a 1 e texto) ou fim (sucesso ou erro).
pub enum PullUpdate {
    Progress { fraction: f32, text: String },
    Done(Result<(), String>),
}

/// `postgres` → (`postgres`, `latest`). Sem tag a API baixaria *todas* as tags.
fn split_ref(reference: &str) -> (String, String) {
    if reference.contains('@') {
        return (reference.to_string(), String::new());
    }
    let last_slash = reference.rfind('/').map_or(0, |i| i + 1);
    match reference[last_slash..].rfind(':') {
        Some(i) => {
            let tag = &reference[last_slash + i + 1..];
            (reference[..last_slash + i].to_string(), if tag.is_empty() { "latest" } else { tag }.to_string())
        }
        None => (reference.to_string(), "latest".into()),
    }
}

/// Soma o progresso por camada do jeito que o `docker pull` mostra.
#[derive(Default)]
struct PullProgress {
    /// id da camada → (bytes atuais, bytes totais, concluída)
    layers: HashMap<String, (i64, i64, bool)>,
    status: String,
}

impl PullProgress {
    /// Atualiza o estado de uma camada com uma mensagem de progresso do Docker.
    fn feed(&mut self, info: &CreateImageInfo) {
        let status = info.status.clone().unwrap_or_default();
        let Some(id) = info.id.clone().filter(|_| !status.starts_with("Pulling from")) else {
            if !status.is_empty() {
                self.status = status;
            }
            return;
        };
        let layer = self.layers.entry(id).or_default();
        let detail = info.progress_detail.as_ref();
        match status.as_str() {
            "Downloading" => {
                layer.0 = detail.and_then(|d| d.current).unwrap_or(layer.0);
                layer.1 = detail.and_then(|d| d.total).unwrap_or(layer.1);
            }
            "Download complete" => layer.0 = layer.1,
            // Só conta como concluída depois de extraída, para a barra não ficar em 100% durante a extração.
            "Pull complete" | "Already exists" => {
                layer.0 = layer.1;
                layer.2 = true;
            }
            _ => {}
        }
    }

    /// Resume o download em (fração de 0 a 1, texto "N/M camadas · x de y").
    fn summary(&self) -> (f32, String) {
        let (cur, total) = self.layers.values().fold((0, 0), |(c, t), l| (c + l.0, t + l.1));
        let done = self.layers.values().filter(|l| l.2).count();
        let n = self.layers.len();
        // Média por camada, para camadas que ainda não começaram não fazerem a barra pular para ~100%.
        let fraction = if n == 0 {
            0.0
        } else {
            let per_layer = |l: &(i64, i64, bool)| if l.2 { 1.0 } else if l.1 > 0 { l.0 as f32 / l.1 as f32 } else { 0.0 };
            self.layers.values().map(per_layer).sum::<f32>() / n as f32
        };
        let bytes = if total > 0 { format!(" · {} de {}", human_bytes(cur as u64), human_bytes(total as u64)) } else { String::new() };
        let text = if n == 0 { self.status.clone() } else { format!("{done}/{n} camadas{bytes}") };
        (fraction, text)
    }
}

/// Baixa uma imagem, enviando o progresso. Descartar o receptor cancela o download.
pub fn pull(reference: String) -> mpsc::UnboundedReceiver<PullUpdate> {
    let (tx, rx) = mpsc::unbounded_channel();
    let docker = match client() {
        Ok(d) => d,
        Err(e) => {
            let _ = tx.send(PullUpdate::Done(Err(e)));
            return rx;
        }
    };
    RT.spawn(async move {
        let (image, tag) = split_ref(reference.trim());
        let opts = CreateImageOptionsBuilder::new().from_image(&image).tag(&tag).build();
        let mut stream = docker.create_image(Some(opts), None, None);
        let mut progress = PullProgress::default();
        let result = loop {
            tokio::select! {
                _ = tx.closed() => return,
                item = stream.next() => match item {
                    Some(Ok(info)) => {
                        if let Some(err) = info.error_detail.as_ref().and_then(|e| e.message.clone()) {
                            break Err(err);
                        }
                        progress.feed(&info);
                        let (fraction, text) = progress.summary();
                        let _ = tx.send(PullUpdate::Progress { fraction, text });
                    }
                    Some(Err(e)) => break Err(e.to_string()),
                    None => break Ok(()),
                },
            }
        };
        let _ = tx.send(PullUpdate::Done(result));
    });
    rx
}

/// Remove sequências de escape ANSI de cor/cursor para os logs aparecerem como texto simples.
pub fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c != '\x1b' {
            out.push(c);
            continue;
        }
        match chars.next() {
            // CSI: parâmetros até um byte final em @..~
            Some('[') => {
                for c in chars.by_ref() {
                    if ('@'..='~').contains(&c) {
                        break;
                    }
                }
            }
            // OSC (títulos, hyperlinks): termina com BEL ou ESC \
            Some(']') => {
                while let Some(c) = chars.next() {
                    if c == '\x07' {
                        break;
                    }
                    if c == '\x1b' {
                        chars.next();
                        break;
                    }
                }
            }
            // escapes nF como ESC ( B: intermediários e depois um byte final
            Some(c) if (' '..='/').contains(&c) => {
                for c in chars.by_ref() {
                    if !(' '..='/').contains(&c) {
                        break;
                    }
                }
            }
            _ => {}
        }
    }
    out
}

/// Bytes em texto: 1536 → "1.5 KB" (a interface troca o ponto por vírgula).
pub fn human_bytes(n: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut v = n as f64;
    let mut u = 0;
    while v >= 1024.0 && u < UNITS.len() - 1 {
        v /= 1024.0;
        u += 1;
    }
    if u == 0 { format!("{n} B") } else { format!("{v:.1} {}", UNITS[u]) }
}

/// Ids de imagem e nomes de volume referenciados por algum container.
pub fn in_use(containers: &[Container]) -> (HashSet<&str>, HashSet<&str>) {
    let images = containers.iter().map(|c| c.image_id.as_str()).collect();
    let volumes = containers.iter().flat_map(|c| c.volumes.iter().map(String::as_str)).collect();
    (images, volumes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use bollard::models::{ContainerCpuStats, ContainerCpuUsage, ContainerMemoryStats};

    #[test]
    fn strips_ansi() {
        assert_eq!(strip_ansi("\x1b[32mok\x1b[0m done"), "ok done");
        assert_eq!(strip_ansi("plain"), "plain");
        assert_eq!(strip_ansi("\x1b(B\x1b[mx"), "x");
        assert_eq!(strip_ansi("\x1b]0;title\x07x"), "x");
        assert_eq!(strip_ansi("\x1b]8;;http://a\x1b\\x"), "x");
        assert_eq!(strip_ansi("ção\x1b"), "ção");
    }

    #[test]
    fn reassembles_lines() {
        let mut buf = b"one\ntw".to_vec();
        assert_eq!(take_lines(&mut buf).as_deref(), Some("one\n"));
        assert_eq!(buf, b"tw");
        assert_eq!(take_lines(&mut buf), None);
        buf.extend_from_slice(&[b'o', 0xc3]); // primeira metade de um caractere UTF-8
        assert_eq!(take_lines(&mut buf), None);
        buf.extend_from_slice(&[0xa7, b'\n']);
        assert_eq!(take_lines(&mut buf).as_deref(), Some("twoç\n"));
    }

    #[test]
    fn splits_image_refs() {
        let s = |r: &str| split_ref(r);
        assert_eq!(s("postgres"), ("postgres".into(), "latest".into()));
        assert_eq!(s("postgres:16"), ("postgres".into(), "16".into()));
        assert_eq!(s("localhost:5000/app"), ("localhost:5000/app".into(), "latest".into()));
        assert_eq!(s("localhost:5000/app:1.2"), ("localhost:5000/app".into(), "1.2".into()));
        assert_eq!(s("ghcr.io/org/img:v1"), ("ghcr.io/org/img".into(), "v1".into()));
        assert_eq!(s("img@sha256:abc"), ("img@sha256:abc".into(), String::new()));
        assert_eq!(s("postgres:"), ("postgres".into(), "latest".into()), "empty tag must not pull every tag");
    }

    #[test]
    fn sums_pull_progress() {
        use bollard::models::ProgressDetail;
        let info = |id: &str, status: &str, cur: i64, total: i64| CreateImageInfo {
            id: Some(id.into()),
            status: Some(status.into()),
            progress_detail: Some(ProgressDetail { current: Some(cur), total: Some(total) }),
            ..Default::default()
        };
        let mut p = PullProgress::default();
        p.feed(&info("16", "Pulling from library/postgres", 0, 0));
        assert!(p.layers.is_empty());
        p.feed(&info("a", "Downloading", 50, 100));
        p.feed(&info("b", "Downloading", 0, 300));
        assert_eq!(p.summary().1, "0/2 camadas · 50 B de 400 B");
        p.feed(&info("a", "Pull complete", 0, 0));
        p.feed(&info("b", "Pull complete", 0, 0));
        let (fraction, text) = p.summary();
        assert_eq!(fraction, 1.0);
        assert_eq!(text, "2/2 camadas · 400 B de 400 B");
    }

    #[test]
    fn detects_crashes() {
        use bollard::models::EventActor;
        let ev = |action: &str, id: &str, exit: &str, time: i64| EventMessage {
            action: Some(action.into()),
            time: Some(time),
            actor: Some(EventActor {
                id: Some(id.into()),
                attributes: Some(HashMap::from([
                    ("exitCode".to_string(), exit.to_string()),
                    ("signal".to_string(), exit.to_string()), // eventos kill: reaproveita como número do sinal
                    ("name".to_string(), "web".to_string()),
                ])),
            }),
            ..Default::default()
        };
        let crashed = |d: &mut CrashDetector, e: EventMessage| matches!(d.feed(&e), Some(DockerEvent::Crashed { .. }));
        let mut d = CrashDetector::default();
        assert!(!crashed(&mut d, ev("die", "a", "0", 0)), "clean exit");
        assert!(crashed(&mut d, ev("die", "a", "1", 10)), "crash");
        assert!(!crashed(&mut d, ev("die", "a", "1", 20)), "crash loop throttled");
        assert!(crashed(&mut d, ev("die", "a", "1", 80)), "after a minute it notifies again");
        assert!(!crashed(&mut d, ev("kill", "b", "15", 100)));
        assert!(!crashed(&mut d, ev("die", "b", "143", 101)), "requested stop");
        assert!(crashed(&mut d, ev("die", "b", "137", 300)), "kill consumed; later crash notifies");
        // docker restart: kill, die, stop, start — e então o novo processo cai na hora.
        for (a, code) in [("kill", "15"), ("die", "143"), ("stop", ""), ("start", "")] {
            assert!(!crashed(&mut d, ev(a, "c", code, 400)));
        }
        assert!(crashed(&mut d, ev("die", "c", "1", 405)), "crash right after a restart notifies");
        // Uma parada graciosa lenta (> 60 s) continua sendo uma parada pedida.
        assert!(!crashed(&mut d, ev("kill", "e", "15", 500)));
        assert!(!crashed(&mut d, ev("die", "e", "143", 650)));
        // Um sinal de recarga não marca o próximo die como esperado.
        assert!(!crashed(&mut d, ev("kill", "f", "1", 700)));
        assert!(crashed(&mut d, ev("die", "f", "2", 710)));
        // Remover um container notificado limpa a notificação dele.
        assert!(matches!(d.feed(&ev("destroy", "f", "", 720)), Some(DockerEvent::Removed { .. })));
    }

    /// Conversa com o engine de verdade. Precisa dos containers de teste `doca-a`/`doca-b`:
    /// `cargo test -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_docker() {
        let docker = |args: &[&str]| std::process::Command::new("docker").args(args).output().expect("docker CLI");
        let wait = |rx: &mut mpsc::UnboundedReceiver<DockerEvent>, want: &dyn Fn(&DockerEvent) -> bool| {
            RT.block_on(async {
                tokio::time::timeout(Duration::from_secs(30), async {
                    while let Some(ev) = rx.recv().await {
                        if want(&ev) {
                            return true;
                        }
                    }
                    false
                })
                .await
                .unwrap_or(false)
            })
        };

        // Detalhes
        let d = RT.block_on(run(|d| details(d, "doca-a".into()))).expect("inspect doca-a");
        let row = |k: &str| d.rows.iter().find(|(name, _)| *name == k).map(|(_, v)| v.clone()).unwrap_or_default();
        assert_eq!(row("Nome"), "doca-a");
        assert!(row("Estado").starts_with("running"), "{}", row("Estado"));
        assert!(row("Comando").contains("\"while true"), "{}", row("Comando"));
        assert!(row("Iniciado em").ends_with("UTC"));
        println!("details ok: {:?}", d.rows);

        // Eventos: uma queda de verdade, depois a remoção
        let mut rx = events();
        std::thread::sleep(Duration::from_secs(2)); // deixa o stream de eventos conectar
        let _ = docker(&["rm", "-f", "doca-crash2"]);
        assert!(docker(&["run", "-d", "--name", "doca-crash2", "python:3.11-slim", "sh", "-c", "sleep 1; exit 5"]).status.success());
        assert!(
            wait(&mut rx, &|e| matches!(e, DockerEvent::Crashed { name, exit_code, .. } if name == "doca-crash2" && exit_code == "5")),
            "crash event"
        );
        docker(&["rm", "doca-crash2"]);
        assert!(wait(&mut rx, &|e| matches!(e, DockerEvent::Removed { .. })), "removed event");
        println!("events ok");

        // Parar/iniciar um projeto inteiro de propósito não é uma queda
        let ids: Vec<String> = ["doca-a", "doca-b"].iter().map(|s| s.to_string()).collect();
        RT.block_on(run({
            let ids = ids.clone();
            move |d| start_stop_all(d, ids, false)
        }))
        .expect("stop all");
        RT.block_on(run(move |d| start_stop_all(d, ids, true))).expect("start all");
        let crashed = RT.block_on(async {
            tokio::time::timeout(Duration::from_secs(3), async {
                while let Some(ev) = rx.recv().await {
                    if matches!(ev, DockerEvent::Crashed { .. }) {
                        return true;
                    }
                }
                false
            })
            .await
            .unwrap_or(false)
        });
        assert!(!crashed, "stop/start must not look like a crash");
        println!("project stop/start ok");

        // Baixar uma imagem que não existe dá erro (nada é baixado)
        let mut pull_rx = pull("doca-imagem-que-nao-existe-xyz:1".into());
        let done = RT.block_on(async {
            while let Some(u) = pull_rx.recv().await {
                if let PullUpdate::Done(r) = u {
                    return r;
                }
            }
            Ok(())
        });
        println!("pull error: {done:?}");
        assert!(done.is_err());
    }

    #[test]
    fn hides_docker_dashboard() {
        let out = with_dashboard_hidden(r#"{"AutoStart": false, "SettingsVersion": 43}"#).unwrap();
        let v: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(v["OpenUIOnStartupDisabled"], true);
        assert_eq!(v["DisplayedOnboarding"], true);
        assert_eq!(v["AutoStart"], false, "other settings are kept");
        assert!(with_dashboard_hidden(r#"{"OpenUIOnStartupDisabled": true}"#).is_some(), "each flag is checked");
        assert_eq!(v["SettingsVersion"], 43);
        assert!(with_dashboard_hidden(&out).is_none(), "no rewrite when already on");
        assert!(with_dashboard_hidden("not json").is_none());
    }

    #[test]
    fn formats_bytes() {
        assert_eq!(human_bytes(512), "512 B");
        assert_eq!(human_bytes(1536), "1.5 KB");
        assert_eq!(human_bytes(3 * 1024 * 1024 * 1024), "3.0 GB");
    }

    #[test]
    fn computes_stats() {
        let cpu = |total, sys| ContainerCpuStats {
            cpu_usage: Some(ContainerCpuUsage { total_usage: Some(total), ..Default::default() }),
            system_cpu_usage: Some(sys),
            online_cpus: Some(4),
            ..Default::default()
        };
        let mut stats = std::collections::HashMap::new();
        stats.insert("inactive_file".to_string(), 100);
        let s = ContainerStatsResponse {
            cpu_stats: Some(cpu(300, 2000)),
            precpu_stats: Some(cpu(100, 1000)),
            memory_stats: Some(ContainerMemoryStats { usage: Some(1100), stats: Some(stats), ..Default::default() }),
            ..Default::default()
        };
        assert_eq!(cpu_percent(&s), Some(80.0)); // 200/1000 * 4 cpus * 100
        assert_eq!(mem_used(&s), Some(1000));
    }
}

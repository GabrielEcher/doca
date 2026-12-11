#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod docker;
mod text_field;
mod tray;
mod ui;
mod update;

use std::{
    borrow::Cow,
    collections::{HashMap, HashSet, VecDeque},
    future::Future,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use bollard::query_parameters::{PruneImagesOptions, RemoveContainerOptionsBuilder, RemoveImageOptionsBuilder, RemoveVolumeOptions};
use docker::{Container, DockerEvent, PullUpdate, Snapshot};
use gpui::{
    Anchor, AnchoredPositionMode, App, AsyncApp, Bounds, ClickEvent, ClipboardItem, Context, Div, Entity, FontWeight,
    ListHorizontalSizingBehavior, ScrollStrategy, SharedString, Stateful, SystemNotification, Task, TitlebarOptions,
    UniformListScrollHandle, WeakEntity, Window, WindowBounds, WindowOptions, anchored, deferred, div, point,
    prelude::*, px, relative, rgb, rgba, size, uniform_list,
};
use gpui_platform::application;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use text_field::{Submit, TextField};
use ui::*;

const MAX_LOG_LINES: usize = 5000;
/// Client timeout for stop/restart: a container's stop grace period can exceed bollard's 120 s default.
const SLOW: Duration = Duration::from_secs(600);
/// State changes arrive through Docker events; this poll only refreshes CPU/memory.
const STATS_EVERY: Duration = Duration::from_secs(3);
/// Samples kept per container for the charts (120 × 3 s = 6 min).
const HISTORY_LEN: usize = 120;
/// How long the "starting Docker" notice stays up before falling back to the offline error.
const ENGINE_START_GRACE: Duration = Duration::from_secs(180);

#[derive(Clone, Copy, PartialEq)]
enum Tab {
    Containers,
    Images,
    Volumes,
}

#[derive(Clone, Copy, PartialEq)]
enum Filter {
    All,
    Running,
    Stopped,
}

#[derive(Clone, Copy, PartialEq)]
enum PanelTab {
    Logs,
    Details,
}

struct Pull {
    image: String,
    fraction: f32,
    text: String,
}

struct Doca {
    tab: Tab,
    snap: Snapshot,
    loaded: bool,
    offline: Option<String>,
    /// When doca asked Docker Desktop to start (cleared once the engine answers).
    engine_starting: Option<Instant>,
    /// Docker is started automatically only once per session; after that it's the button.
    engine_autostarted: bool,
    /// `docker desktop stop` is running.
    stopping: bool,
    /// A newer doca release, found at startup.
    update: Option<update::Update>,
    error: Option<String>,
    /// Keys of items with an action in flight.
    busy: HashSet<String>,
    /// Key of the item whose "Remover" was clicked once and awaits confirmation.
    confirm: Option<String>,
    filter: Filter,
    /// Container whose "⋯" menu is open.
    menu: Option<String>,
    search: Entity<TextField>,
    /// Compose projects the user collapsed.
    collapsed: HashSet<String>,

    /// Container (id, name) shown in the bottom panel.
    panel: Option<(String, String)>,
    panel_tab: PanelTab,
    logs: Vec<SharedString>,
    log_scroll: UniformListScrollHandle,
    /// False once the log stream ended (container stopped); reopened when it runs again.
    logs_live: bool,
    _logs_task: Option<Task<()>>,
    details: Option<Result<docker::Details, String>>,
    _details_task: Option<Task<()>>,

    pull_field: Entity<TextField>,
    pulling: Option<Pull>,
    _pull_task: Option<Task<()>>,

    /// Recent (cpu %, memory bytes) samples per container id, for the charts.
    history: HashMap<String, VecDeque<(f32, u64)>>,
    last_sample: Instant,

    /// Refresh generations: a slow, older snapshot never overwrites a newer one.
    req: u64,
    shown: u64,
    _poll: Task<()>,
    _events: Task<()>,
}

/// Fetches everything from Docker and stores it. Returns false once the view is gone.
async fn reload(this: &WeakEntity<Doca>, cx: &mut AsyncApp) -> bool {
    let Ok(generation) = this.update(cx, |this, _| {
        this.req += 1;
        this.req
    }) else {
        return false;
    };
    let snap = docker::run(docker::snapshot).await;
    this.update(cx, |this, cx| {
        if generation < this.shown {
            return;
        }
        this.shown = generation;
        match snap {
            Ok(s) => {
                this.snap = s;
                this.offline = None;
                this.engine_starting = None;
                this.record_history();
                this.follow_restarts(cx);
                // Keeps health/state current; skipped when follow_restarts just closed the panel.
                if this.panel.is_some() && this.panel_tab == PanelTab::Details {
                    this.load_details(cx);
                }
            }
            Err(e) => {
                this.offline = Some(e);
                if !this.engine_autostarted {
                    this.engine_autostarted = true;
                    this.start_engine(cx);
                }
            }
        }
        this.loaded = true;
        cx.notify();
    })
    .is_ok()
}

impl Doca {
    fn new(cx: &mut Context<Self>) -> Self {
        let poll = cx.spawn(async move |this, cx| {
            while reload(&this, cx).await {
                cx.background_executor().timer(STATS_EVERY).await;
            }
        });
        let events = cx.spawn(async move |this, cx| {
            let mut rx = docker::events();
            while let Some(first) = rx.recv().await {
                // Coalesce a burst (compose up/down emits dozens of events) into one refresh.
                cx.background_executor().timer(Duration::from_millis(300)).await;
                let mut batch = vec![first];
                while let Ok(ev) = rx.try_recv() {
                    batch.push(ev);
                }
                let ok = this.update(cx, |_, cx| {
                    for ev in &batch {
                        match ev {
                            DockerEvent::Crashed { id, name, exit_code } => notify_crash(id, name, exit_code, cx),
                            DockerEvent::Removed { id } => cx.dismiss_system_notification(id).detach(),
                            DockerEvent::Changed => {}
                        }
                    }
                });
                if ok.is_err() || !reload(&this, cx).await {
                    return;
                }
            }
        });

        cx.spawn(async move |this, cx| {
            let found = cx.background_executor().spawn(async { update::check() }).await;
            let _ = this.update(cx, |this, cx| {
                this.update = found;
                cx.notify();
            });
        })
        .detach();

        let search = cx.new(|cx| TextField::new("Buscar por nome, imagem ou projeto", Some("search"), cx));
        cx.observe(&search, |_, _, cx| cx.notify()).detach();
        let pull_field = cx.new(|cx| TextField::new("Baixar imagem, ex: postgres:16", Some("download"), cx));
        cx.observe(&pull_field, |_, _, cx| cx.notify()).detach();
        cx.subscribe(&pull_field, |this, _, _: &Submit, cx| this.start_pull(cx)).detach();

        Self {
            tab: Tab::Containers,
            snap: Snapshot { containers: vec![], images: vec![], volumes: vec![] },
            loaded: false,
            offline: None,
            engine_starting: None,
            engine_autostarted: false,
            stopping: false,
            update: None,
            error: None,
            busy: HashSet::new(),
            confirm: None,
            filter: Filter::All,
            menu: None,
            search,
            collapsed: HashSet::new(),
            panel: None,
            panel_tab: PanelTab::Logs,
            logs: vec![],
            log_scroll: UniformListScrollHandle::new(),
            logs_live: false,
            _logs_task: None,
            details: None,
            _details_task: None,
            pull_field,
            pulling: None,
            _pull_task: None,
            history: HashMap::new(),
            last_sample: Instant::now(),
            req: 0,
            shown: 0,
            _poll: poll,
            _events: events,
        }
    }

    /// Appends one CPU/memory sample per running container (at most one per poll period).
    fn record_history(&mut self) {
        if self.last_sample.elapsed() < STATS_EVERY - Duration::from_millis(500) {
            return;
        }
        self.last_sample = Instant::now();
        let ids: HashSet<&str> = self.snap.containers.iter().map(|c| c.id.as_str()).collect();
        self.history.retain(|id, _| ids.contains(id.as_str()));
        for c in self.snap.containers.iter().filter(|c| c.state == "running") {
            let (Some(cpu), Some(mem)) = (c.cpu, c.mem) else { continue };
            let h = self.history.entry(c.id.clone()).or_default();
            if h.len() == HISTORY_LEN {
                h.pop_front();
            }
            h.push_back((cpu as f32, mem));
        }
    }

    fn start_engine(&mut self, cx: &mut Context<Self>) {
        self.engine_starting = Some(Instant::now());
        cx.notify();
        cx.spawn(async move |this, cx| {
            let launched = docker::start_engine().await;
            let _ = this.update(cx, |this, cx| {
                if !launched {
                    this.engine_starting = None;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn stop_engine(&mut self, cx: &mut Context<Self>) {
        self.confirm = None;
        self.stopping = true;
        // Docker is off on purpose now: don't let the offline check start it again.
        self.engine_autostarted = true;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let res = docker::stop_engine().await;
            let _ = this.update(cx, |this, cx| {
                this.stopping = false;
                if let Err(e) = res {
                    this.error = Some(e);
                }
                cx.notify();
            });
            reload(&this, cx).await;
        })
        .detach();
    }

    fn engine_is_starting(&self) -> bool {
        self.offline.is_some() && self.engine_starting.is_some_and(|t| t.elapsed() < ENGINE_START_GRACE)
    }

    /// Runs a Docker action for `key`, shows its error if any, then refreshes.
    fn act(&mut self, key: String, job: impl Future<Output = Result<(), String>> + 'static, cx: &mut Context<Self>) {
        self.confirm = None;
        self.busy.insert(key.clone());
        cx.notify();
        cx.spawn(async move |this, cx| {
            let res = job.await;
            // Refresh first so the row never flashes its pre-action buttons.
            reload(&this, cx).await;
            let _ = this.update(cx, |this, cx| {
                this.busy.remove(&key);
                if let Err(e) = res {
                    this.error = Some(e);
                }
                cx.notify();
            });
        })
        .detach();
    }

    // ---------- bottom panel (logs + details) ----------

    fn open_panel(&mut self, id: String, name: String, tab: PanelTab, cx: &mut Context<Self>) {
        if self.panel.as_ref().is_none_or(|(p, _)| *p != id) {
            self.details = None;
            self._details_task = None;
            self.open_logs(id, name, cx);
        }
        self.panel_tab = tab;
        if tab == PanelTab::Details {
            self.load_details(cx);
        }
        cx.notify();
    }

    fn open_logs(&mut self, id: String, name: String, cx: &mut Context<Self>) {
        self.logs.clear();
        let mut rx = docker::follow_logs(id.clone());
        self.panel = Some((id, name));
        self.logs_live = true;
        // Dropping this task (closing or switching) drops `rx`, which stops the stream.
        self._logs_task = Some(cx.spawn(async move |this, cx| {
            while let Some(mut text) = rx.recv().await {
                while let Ok(more) = rx.try_recv() {
                    text.push_str(&more);
                }
                if this.update(cx, |this, cx| this.push_logs(&text, cx)).is_err() {
                    return;
                }
            }
            let _ = this.update(cx, |this, cx| {
                this.logs_live = false;
                this.push_logs("[doca] container parado — os logs voltam quando ele iniciar\n", cx);
            });
        }));
        cx.notify();
    }

    fn load_details(&mut self, cx: &mut Context<Self>) {
        let Some((id, _)) = self.panel.clone() else { return };
        self._details_task = Some(cx.spawn(async move |this, cx| {
            let res = docker::run(move |d| docker::details(d, id)).await;
            let _ = this.update(cx, |this, cx| {
                this.details = Some(res);
                cx.notify();
            });
        }));
    }

    /// Reopens the log stream after a restart, closes the panel if the container is gone.
    fn follow_restarts(&mut self, cx: &mut Context<Self>) {
        let Some((id, name)) = self.panel.clone() else { return };
        match self.snap.containers.iter().find(|c| c.id == id) {
            None => self.close_panel(cx),
            Some(c) if c.state == "running" && !self.logs_live => self.open_logs(id, name, cx),
            Some(_) => {}
        }
    }

    fn close_panel(&mut self, cx: &mut Context<Self>) {
        self.panel = None;
        self._logs_task = None;
        self._details_task = None;
        self.details = None;
        self.logs.clear();
        cx.notify();
    }

    fn push_logs(&mut self, text: &str, cx: &mut Context<Self>) {
        let clean = docker::strip_ansi(text);
        self.logs.extend(clean.lines().map(|l| SharedString::from(l.to_string())));
        if self.logs.len() > MAX_LOG_LINES {
            self.logs.drain(..self.logs.len() - MAX_LOG_LINES);
        }
        // ponytail: always follows the tail; add "pause scroll" if reading old lines gets annoying.
        self.log_scroll.scroll_to_item(self.logs.len().saturating_sub(1), ScrollStrategy::Bottom);
        cx.notify();
    }

    /// A crash notification was clicked: show that container's logs.
    fn show_crashed(&mut self, id: String, cx: &mut Context<Self>) {
        let Some(c) = self.snap.containers.iter().find(|c| c.id == id) else {
            self.error = Some("Esse container já foi removido; os logs dele não existem mais.".into());
            cx.notify();
            return;
        };
        let name = c.name.clone();
        self.tab = Tab::Containers;
        self.open_panel(id, name, PanelTab::Logs, cx);
    }

    // ---------- pull ----------

    fn start_pull(&mut self, cx: &mut Context<Self>) {
        let image = self.pull_field.read(cx).text.trim().to_string();
        if image.is_empty() || self.pulling.is_some() {
            return;
        }
        let mut rx = docker::pull(image.clone());
        self.pulling = Some(Pull { image: image.clone(), fraction: 0.0, text: "Conectando ao registry…".into() });
        // The task lives in its own field so finishing (pulling = None) does not drop it mid-run.
        self._pull_task = Some(cx.spawn(async move |this, cx| {
            while let Some(mut update) = rx.recv().await {
                while let Ok(newer) = rx.try_recv() {
                    update = newer; // keep the latest; Done is always the last message
                }
                let finished = this.update(cx, |this, cx| {
                    let finished = match update {
                        PullUpdate::Progress { fraction, text } => {
                            if let Some(p) = &mut this.pulling {
                                p.fraction = fraction;
                                p.text = text;
                            }
                            false
                        }
                        PullUpdate::Done(res) => {
                            this.pulling = None;
                            match res {
                                // Don't wipe a new name the user typed while this pull ran.
                                Ok(()) => this.pull_field.update(cx, |f, cx| {
                                    if f.text.trim() == image {
                                        f.clear(cx)
                                    }
                                }),
                                Err(e) => this.error = Some(format!("Não consegui baixar {image}: {e}")),
                            }
                            true
                        }
                    };
                    cx.notify();
                    finished
                });
                if !matches!(finished, Ok(false)) {
                    break;
                }
            }
            reload(&this, cx).await;
        }));
        cx.notify();
    }

    fn cancel_pull(&mut self, cx: &mut Context<Self>) {
        self.pulling = None;
        self._pull_task = None; // drops the receiver, which aborts the download
        cx.notify();
    }
    // ---------- rendering ----------

    fn rail(&self, cx: &mut Context<Self>) -> Div {
        let running = self.snap.containers.iter().filter(|c| c.state == "running").count();
        let (status, color) = match (&self.offline, self.loaded) {
            _ if self.stopping => ("Parando o Docker…", AMBER),
            _ if self.engine_is_starting() => ("Iniciando o Docker…", AMBER),
            (_, false) => ("Conectando ao Docker…", AMBER),
            (Some(_), _) => ("Docker offline", RED),
            (None, _) => ("Docker conectado", GREEN),
        };
        div()
            .w(px(64.))
            .h_full()
            .flex_none()
            .flex()
            .flex_col()
            .items_center()
            .gap_2()
            .py_4()
            .bg(rgb(RAIL))
            .border_r_1()
            .border_color(rgb(BORDER))
            .child(logo(40.).mb_2())
            .child(self.nav(Tab::Containers, "containers", format!("Containers · {running}/{} rodando", self.snap.containers.len()), cx))
            .child(self.nav(Tab::Images, "images", format!("Imagens · {}", self.snap.images.len()), cx))
            .child(self.nav(Tab::Volumes, "volumes", format!("Volumes · {}", self.snap.volumes.len()), cx))
            .child(div().flex_1())
            .when(self.loaded && self.offline.is_none() && !self.stopping, |d| {
                let confirming = self.confirm.as_deref() == Some("engine");
                let tip_text = if confirming { "Clique de novo para parar o Docker e todos os containers" } else { "Parar o Docker" };
                d.child(
                    icon_button("stop-engine", "stop", if confirming { Tone::Danger } else { Tone::Secondary })
                        .when(confirming, |b| b.bg(rgb(RED_BG)))
                        .tooltip(tip(tip_text))
                        .on_click(cx.listener(|this, _, _, cx| {
                            if this.confirm.as_deref() == Some("engine") {
                                this.stop_engine(cx);
                            } else {
                                this.confirm = Some("engine".into());
                                cx.notify();
                            }
                        })),
                )
            })
            .child(
                div()
                    .id("docker-status")
                    .size(px(24.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(div().size(px(8.)).rounded_full().bg(rgb(color)))
                    .tooltip(tip(status)),
            )
    }

    fn nav(&self, tab: Tab, icon_name: &'static str, label: String, cx: &mut Context<Self>) -> Stateful<Div> {
        let active = self.tab == tab;
        div()
            .id(SharedString::from(format!("nav-{icon_name}")))
            .size(px(38.))
            .flex()
            .items_center()
            .justify_center()
            .rounded_lg()
            .cursor_pointer()
            .when(active, |d| d.bg(rgb(ACCENT_SOFT)))
            .when(!active, |d| d.hover(|s| s.bg(rgb(HOVER))))
            .child(icon(icon_name, if active { ACCENT_TEXT } else { MUTED }).size(px(19.)))
            .tooltip(tip(label))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.tab = tab;
                this.confirm = None;
                this.menu = None;
                cx.notify();
            }))
    }

    fn header(&self, cx: &mut Context<Self>) -> Div {
        let (title, subtitle) = match self.tab {
            Tab::Containers => {
                let all = &self.snap.containers;
                let running = all.iter().filter(|c| c.state == "running").count();
                let cpu: f64 = all.iter().filter_map(|c| c.cpu).sum();
                let mem: u64 = all.iter().filter_map(|c| c.mem).sum();
                let usage = if running > 0 { format!(" · {} CPU · {}", percent(cpu), bytes(mem)) } else { String::new() };
                ("Containers", format!("{running} de {} rodando{usage}", all.len()))
            }
            // ponytail: no size total here; images share layers, so summing sizes overcounts.
            Tab::Images => {
                let n = self.snap.images.len();
                ("Imagens", format!("{n} {}", if n == 1 { "imagem" } else { "imagens" }))
            }
            Tab::Volumes => {
                let (_, used) = docker::in_use(&self.snap.containers);
                let n = self.snap.volumes.iter().filter(|v| used.contains(v.name.as_str())).count();
                let total = self.snap.volumes.len();
                ("Volumes", format!("{total} {} · {n} em uso", if total == 1 { "volume" } else { "volumes" }))
            }
        };
        let right = match self.tab {
            Tab::Containers => Some(self.filter_control(cx)),
            Tab::Images => Some(div().child(self.guarded(
                "prune-images".into(),
                true,
                text_look("prune-images", Some("broom"), "Limpar imagens sem tag", Tone::Secondary),
                |_| docker::run(|d| async move { d.prune_images(None::<PruneImagesOptions>).await.map(drop) }),
                cx,
            ))),
            Tab::Volumes => None,
        };
        let below = match self.tab {
            Tab::Containers => Some(div().child(self.search.clone())),
            Tab::Images => Some(
                div().flex().items_center().gap_2().child(div().flex_1().child(self.pull_field.clone())).child(
                    match self.pulling {
                        Some(_) => text_button("cancel-pull", Some("close"), "Cancelar", Tone::Secondary)
                            .on_click(cx.listener(|this, _, _, cx| this.cancel_pull(cx))),
                        None => text_button("pull", Some("download"), "Baixar", Tone::Primary)
                            .on_click(cx.listener(|this, _, _, cx| this.start_pull(cx))),
                    },
                ),
            ),
            Tab::Volumes => None,
        };
        div()
            .flex()
            .flex_col()
            .flex_none()
            .gap_3()
            .px_5()
            .pt_4()
            .pb_3()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .min_w_0()
                            .child(div().text_size(px(18.)).font_weight(FontWeight::SEMIBOLD).child(title))
                            .child(div().text_size(px(12.)).text_color(rgb(MUTED)).child(subtitle)),
                    )
                    .child(div().flex_1())
                    .children(right),
            )
            .children(below)
            .children(self.pull_progress())
    }

    fn filter_control(&self, cx: &mut Context<Self>) -> Div {
        let item = |id: &'static str, label: &'static str, f: Filter, cx: &mut Context<Self>| {
            segment(id, label, self.filter == f).on_click(cx.listener(move |this, _, _, cx| {
                this.filter = f;
                cx.notify();
            }))
        };
        segmented()
            .child(item("f-all", "Todos", Filter::All, cx))
            .child(item("f-running", "Rodando", Filter::Running, cx))
            .child(item("f-stopped", "Parados", Filter::Stopped, cx))
    }

    fn pull_progress(&self) -> Option<Div> {
        let p = self.pulling.as_ref().filter(|_| self.tab == Tab::Images)?;
        Some(
            div()
                .flex()
                .items_center()
                .gap_3()
                .text_size(px(12.))
                .child(div().flex_none().child(format!("Baixando {}", p.image)))
                .child(
                    div()
                        .flex_1()
                        .h(px(6.))
                        .rounded_full()
                        .bg(rgb(RAISED))
                        .child(div().h_full().rounded_full().bg(rgb(ACCENT)).w(relative(p.fraction.clamp(0.0, 1.0)))),
                )
                .child(div().flex_none().text_color(rgb(MUTED)).child(p.text.clone())),
        )
    }

    fn banners(&self, cx: &mut Context<Self>) -> Vec<Div> {
        let mut out = vec![];
        if self.stopping {
            out.push(banner("Parando o Docker… isso pode levar alguns segundos.".into(), Kind::Warn));
        } else if self.engine_is_starting() {
            out.push(banner("Iniciando o Docker… isso costuma levar de 10 a 60 segundos.".into(), Kind::Warn));
        } else if let Some(e) = &self.offline {
            out.push(
                banner(
                    format!("Não consegui falar com o Docker: {e}. O engine (Docker Desktop ou dockerd no WSL) precisa estar rodando."),
                    Kind::Bad,
                )
                .child(
                    text_button("start-engine", Some("play"), "Iniciar Docker", Tone::Secondary)
                        .on_click(cx.listener(|this, _, _, cx| this.start_engine(cx))),
                ),
            );
        }
        if let Some(u) = &self.update {
            let page = u.page.clone();
            out.push(
                banner(format!("Nova versão do doca disponível: {}", u.version), Kind::Warn)
                    .child(text_button("get-update", Some("download"), "Baixar", Tone::Secondary).on_click(move |_, _, cx| cx.open_url(&page)))
                    .child(icon_button("dismiss-update", "close", Tone::Secondary).tooltip(tip("Fechar")).on_click(cx.listener(|this, _, _, cx| {
                        this.update = None;
                        cx.notify();
                    }))),
            );
        }
        out
    }

    /// Modal with the full error text (the banner cut long Docker messages off).
    fn error_dialog(&self, cx: &mut Context<Self>) -> Option<Stateful<Div>> {
        let e = self.error.clone()?;
        let (title, hint) = explain_error(&e);
        let close = cx.listener(|this, _, _, cx| {
            this.error = None;
            cx.notify();
        });
        let copy_text = e.clone();
        Some(
            div()
                .id("error-backdrop")
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .bg(rgba(0x000000b3))
                .occlude()
                .child(
                    card()
                        .w(px(560.))
                        .max_w_full()
                        .p_5()
                        .gap_3()
                        .child(div().text_size(px(15.)).font_weight(FontWeight::SEMIBOLD).text_color(rgb(RED)).child(title))
                        .when_some(hint, |d, h| d.child(div().text_color(rgb(TEXT)).child(h)))
                        .child(
                            div()
                                .id("error-text")
                                .max_h(px(220.))
                                .overflow_y_scroll()
                                .p_3()
                                .rounded_lg()
                                .bg(rgb(BG))
                                .font_family(MONO)
                                .text_size(px(12.))
                                .text_color(rgb(SUBTLE))
                                .child(e),
                        )
                        .child(
                            div()
                                .flex()
                                .justify_end()
                                .gap_2()
                                .child(text_button("copy-error", Some("copy"), "Copiar erro", Tone::Secondary).on_click(cx.listener(
                                    move |_, _, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(copy_text.clone())),
                                )))
                                .child(text_button("dismiss-error", None, "Fechar", Tone::Secondary).on_click(close)),
                        ),
                ),
        )
    }

    /// Wraps `look` with the click behavior: runs `job` (with a second click to confirm when
    /// `confirm`), and shows the busy look while it runs.
    fn guarded<Fut>(
        &self,
        key: String,
        confirm: bool,
        look: impl FnOnce(Guard) -> Stateful<Div>,
        job: impl Fn(&mut Self) -> Fut + 'static,
        cx: &mut Context<Self>,
    ) -> Stateful<Div>
    where
        Fut: Future<Output = Result<(), String>> + 'static,
    {
        if self.busy.contains(&key) {
            return look(Guard::Busy);
        }
        if confirm && self.confirm.as_deref() != Some(key.as_str()) {
            return look(Guard::Idle).on_click(cx.listener(move |this, _, _, cx| {
                this.confirm = Some(key.clone());
                cx.notify();
            }));
        }
        look(if confirm { Guard::Confirm } else { Guard::Idle }).on_click(cx.listener(move |this, ev: &ClickEvent, _, cx| {
            // The second click of a double-click must not count as the confirmation.
            if confirm && ev.click_count() > 1 {
                return;
            }
            let fut = job(this);
            this.act(key.clone(), fut, cx);
        }))
    }

    fn containers(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let query = self.search.read(cx).text.trim().to_lowercase();
        let visible: Vec<&Container> = self
            .snap
            .containers
            .iter()
            .filter(|c| match self.filter {
                Filter::All => true,
                Filter::Running => is_live(&c.state),
                Filter::Stopped => !is_live(&c.state),
            })
            .filter(|c| query.is_empty() || [&c.name, &c.image, &c.project].iter().any(|s| s.to_lowercase().contains(&query)))
            .collect();
        // Containers are sorted by (project, name), so each project is one contiguous run.
        let cards: Vec<Div> =
            visible.chunk_by(|a, b| a.project == b.project).map(|group| self.project_card(&group[0].project, group, !query.is_empty(), cx)).collect();
        let empty = if self.snap.containers.is_empty() { "Nenhum container ainda." } else { "Nenhum container encontrado com esse filtro." };
        list_area("containers", cards, empty)
    }

    fn toggle_project(&mut self, project: &str, cx: &mut Context<Self>) {
        // While searching every group is forced open; don't flip hidden state.
        if !self.search.read(cx).text.trim().is_empty() {
            return;
        }
        if !self.collapsed.remove(project) {
            self.collapsed.insert(project.to_string());
        }
        cx.notify();
    }

    fn project_card(&self, project: &str, visible: &[&Container], searching: bool, cx: &mut Context<Self>) -> Div {
        let standalone = project.is_empty();
        // Counts and bulk actions cover the whole project, even containers hidden by filters.
        let all: Vec<&Container> = self.snap.containers.iter().filter(|c| c.project == project).collect();
        let running = all.iter().filter(|c| c.state == "running").count();
        let cpu: f64 = all.iter().filter_map(|c| c.cpu).sum();
        let mem: u64 = all.iter().filter_map(|c| c.mem).sum();
        let live: Vec<String> = all.iter().filter(|c| is_live(&c.state)).map(|c| c.id.clone()).collect();
        let stopped: Vec<String> = all.iter().filter(|c| !is_live(&c.state)).map(|c| c.id.clone()).collect();
        let expanded = searching || !self.collapsed.contains(project);
        let p = project.to_string();
        let rows: Vec<Div> = if expanded {
            // The header's bottom border already separates the first row.
            visible.iter().enumerate().map(|(i, c)| self.container_row(c, cx).when(i == 0, |r| r.border_t_0())).collect()
        } else {
            vec![]
        };

        let (title, subtitle) = if standalone {
            ("Containers avulsos".to_string(), format!("fora de projetos compose · {running}/{} rodando", all.len()))
        } else {
            (p.clone(), format!("compose · {running}/{} rodando", all.len()))
        };
        let badge = if standalone { avatar().child(icon("containers", ACCENT_TEXT)) } else { avatar().child(initials(project)) };

        let start_all = (!standalone && !stopped.is_empty()).then(|| {
            let key = format!("proj-start-{p}");
            self.guarded(key.clone(), false, text_look(key, Some("play"), "Iniciar tudo", Tone::Primary), move |_| {
                let ids = stopped.clone();
                docker::run(move |d| docker::start_stop_all(d, ids, true))
            }, cx)
        });
        let stop_all = (!standalone && !live.is_empty()).then(|| {
            let key = format!("proj-stop-{p}");
            self.guarded(key.clone(), false, text_look(key, Some("stop"), "Parar tudo", Tone::Secondary), move |_| {
                let ids = live.clone();
                docker::run(move |d| docker::start_stop_all(d, ids, false))
            }, cx)
        });
        let chevron = {
            let p = p.clone();
            icon_button(SharedString::from(format!("chev-{p}")), if expanded { "chevron-down" } else { "chevron-right" }, Tone::Secondary)
                .tooltip(tip(if expanded { "Recolher" } else { "Expandir" }))
                .on_click(cx.listener(move |this, _, _, cx| this.toggle_project(&p, cx)))
        };

        let header = div()
            .flex()
            .items_center()
            .gap_3()
            .px_4()
            .py_3()
            .bg(rgb(CARD_HEADER))
            // gpui clips children to a rectangle, so the band rounds its own top corners (card radius - border).
            .rounded_t(px(11.))
            .when(rows.is_empty(), |d| d.rounded_b(px(11.)))
            .when(!rows.is_empty(), |d| d.border_b_1().border_color(rgb(BORDER)))
            .child(
                div()
                    .id(SharedString::from(format!("proj-{p}")))
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap_3()
                    .cursor_pointer()
                    .child(badge)
                    .child(
                        div()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .child(div().truncate().font_weight(FontWeight::SEMIBOLD).child(title))
                            .child(div().truncate().text_size(px(11.)).text_color(rgb(MUTED)).child(subtitle)),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| this.toggle_project(&p, cx))),
            )
            .when(running > 0, |d| d.child(chip(format!("CPU {}", percent(cpu)))).child(chip(format!("MEM {}", bytes(mem)))))
            .children(start_all)
            .children(stop_all)
            .child(chevron);

        card().child(header).children(rows)
    }

    fn container_row(&self, c: &Container, cx: &mut Context<Self>) -> Div {
        let id = c.id.clone();
        let name = c.name.clone();
        let running = c.state == "running";
        let (label, kind, detail) = status_label(&c.state, &c.status);

        let mut actions: Vec<Stateful<Div>> = vec![];
        {
            let id = id.clone();
            actions.push(if c.state == "paused" {
                let key = format!("unpause-{id}");
                self.guarded(key.clone(), false, icon_look(key, "play", Tone::Success, "Retomar"), move |_| {
                    let id = id.clone();
                    docker::run(|d| async move { d.unpause_container(&id).await })
                }, cx)
            } else if is_live(&c.state) {
                let key = format!("stop-{id}");
                self.guarded(key.clone(), false, icon_look(key, "stop", Tone::Secondary, "Parar"), move |_| {
                    let id = id.clone();
                    docker::run(|d| async move { d.with_timeout(SLOW).stop_container(&id, None).await.map(drop) })
                }, cx)
            } else {
                let key = format!("start-{id}");
                self.guarded(key.clone(), false, icon_look(key, "play", Tone::Success, "Iniciar"), move |_| {
                    let id = id.clone();
                    docker::run(|d| async move { d.start_container(&id, None).await.map(drop) })
                }, cx)
            });
        }
        if running {
            let key = format!("restart-{id}");
            let rid = id.clone();
            actions.push(self.guarded(key.clone(), false, icon_look(key, "restart", Tone::Secondary, "Reiniciar"), move |_| {
                let id = rid.clone();
                docker::run(|d| async move { d.with_timeout(SLOW).restart_container(&id, None).await })
            }, cx));
            let sid = id.clone();
            actions.push(
                icon_button(SharedString::from(format!("sh-{id}")), "terminal", Tone::Secondary).tooltip(tip("Abrir terminal")).on_click(
                    cx.listener(move |this, _, _, cx| match docker::open_shell(&sid) {
                        Ok(failed_fast) => cx
                            .spawn(async move |this, cx| {
                                if failed_fast.await {
                                    let _ = this.update(cx, |this, cx| {
                                        this.error = Some("O terminal fechou logo: o container precisa ter sh.".into());
                                        cx.notify();
                                    });
                                }
                            })
                            .detach(),
                        Err(e) => {
                            this.error = Some(format!("Não consegui abrir o terminal (docker no PATH?): {e}"));
                            cx.notify();
                        }
                    }),
                ),
            );
        }
        {
            let (id, name) = (id.clone(), name.clone());
            actions.push(
                icon_button(SharedString::from(format!("logs-{id}")), "logs", Tone::Secondary)
                    .tooltip(tip("Logs"))
                    .on_click(cx.listener(move |this, _, _, cx| this.open_panel(id.clone(), name.clone(), PanelTab::Logs, cx))),
            );
        }
        actions.push(self.more_menu(c, cx));

        let title = {
            let (id, name) = (id.clone(), name.clone());
            div()
                .id(SharedString::from(format!("name-{id}")))
                .truncate()
                .font_weight(FontWeight::MEDIUM)
                .cursor_pointer()
                .hover(|s| s.underline())
                .when(!is_live(&c.state), |d| d.text_color(rgb(SUBTLE)))
                .child(name.clone())
                .on_click(cx.listener(move |this, _, _, cx| this.open_panel(id.clone(), name.clone(), PanelTab::Details, cx)))
        };
        let subtitle = div()
            .flex()
            .items_center()
            .gap_1p5()
            .min_w_0()
            .text_size(px(11.))
            .text_color(rgb(MUTED))
            .child(div().min_w_0().truncate().child(c.image.clone()))
            .children(c.ports.iter().map(|&(host, inner, tcp)| {
                let port = div().id(SharedString::from(format!("port-{id}-{host}-{tcp}"))).flex_none();
                if !tcp {
                    return port.child(format!(":{host}/udp")).tooltip(tip(format!("Porta {inner}/udp no container")));
                }
                port.text_color(rgb(LINK))
                    .cursor_pointer()
                    .hover(|s| s.underline())
                    .child(format!(":{host}"))
                    .tooltip(tip(format!("Abrir localhost:{host} (porta {inner} no container)")))
                    .on_click(move |_, _, cx| cx.open_url(&format!("http://localhost:{host}")))
            }));

        let selected = self.panel.as_ref().is_some_and(|(p, _)| *p == c.id);
        row()
            .when(selected, |d| d.bg(rgb(ROW_HOVER)))
            .child(div().flex_1().min_w_0().flex().flex_col().gap(px(1.)).child(title).child(subtitle))
            .child(pill(SharedString::from(format!("st-{id}")), label, kind).tooltip(tip(detail)))
            .child(
                div().w(px(180.)).flex_none().flex().items_center().justify_end().gap_2().text_size(px(12.)).text_color(rgb(SUBTLE)).when(running, |d| {
                    let cpu: Vec<f32> = self.history.get(&c.id).map(|h| h.iter().map(|s| s.0).collect()).unwrap_or_default();
                    // Scale at least to 5 % so an idle container doesn't look busy.
                    let max = cpu.iter().copied().fold(5., f32::max);
                    d.child(spark(&cpu, max, 20, 16., ACCENT).w(px(60.)).flex_none())
                        .child(format!("{} · {}", c.cpu.map(percent).unwrap_or_default(), c.mem.map(bytes).unwrap_or_default()))
                }),
            )
            .child(div().w(px(146.)).flex_none().flex().justify_end().gap_1().children(actions))
    }

    /// "⋯" button with a small menu: details and remove (with confirmation).
    fn more_menu(&self, c: &Container, cx: &mut Context<Self>) -> Stateful<Div> {
        let id = c.id.clone();
        let open = self.menu.as_deref() == Some(id.as_str());
        let button = {
            let id = id.clone();
            // Only opens: while open, a click anywhere outside the menu (this button included) closes it
            // via on_mouse_down_out; a toggle here would reopen it on the following mouse up.
            icon_button(SharedString::from(format!("more-{id}")), "more", Tone::Secondary).tooltip(tip("Mais ações")).when(
                !open,
                |b| {
                    b.on_click(cx.listener(move |this, _, _, cx| {
                        this.menu = Some(id.clone());
                        this.confirm = None;
                        cx.notify();
                    }))
                },
            )
        };
        if !open {
            return button;
        }
        let details = {
            let (id, name) = (id.clone(), c.name.clone());
            menu_item(format!("mi-details-{id}"), "info", "Detalhes", TEXT).on_click(cx.listener(move |this, _, _, cx| {
                this.menu = None;
                this.open_panel(id.clone(), name.clone(), PanelTab::Details, cx);
            }))
        };
        let remove = {
            let key = format!("rm-{id}");
            let look_key = key.clone();
            let id = id.clone();
            self.guarded(
                key,
                true,
                move |g| match g {
                    Guard::Idle => menu_item(look_key, "trash", "Remover", RED),
                    Guard::Confirm => menu_item(look_key, "trash", "Confirmar remoção", RED).bg(rgb(RED_BG)),
                    Guard::Busy => menu_item(look_key, "trash", "Removendo…", MUTED),
                },
                move |this| {
                    this.menu = None;
                    if this.panel.as_ref().is_some_and(|(p, _)| *p == id) {
                        this.panel = None;
                        this._logs_task = None;
                        this._details_task = None;
                    }
                    let id = id.clone();
                    docker::run(|d| async move {
                        let opts = RemoveContainerOptionsBuilder::new().force(true).build();
                        d.remove_container(&id, Some(opts)).await
                    })
                },
                cx,
            )
        };
        let menu = div()
            .occlude()
            .w(px(190.))
            .p_1()
            .flex()
            .flex_col()
            .rounded_lg()
            .bg(rgb(ROW_HOVER))
            .border_1()
            .border_color(rgb(BORDER))
            .shadow_lg()
            .font_family(FONT)
            .text_size(px(13.))
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                this.menu = None;
                this.confirm = None;
                cx.notify();
            }))
            .child(details)
            .child(remove);
        // The wrapper pins the anchored origin to the button's corner (the button centers its children).
        button.child(
            div().absolute().top_0().left_0().child(
                deferred(
                    anchored()
                        .position_mode(AnchoredPositionMode::Local)
                        .attach(Bounds::new(point(px(0.), px(0.)), size(px(26.), px(26.))), Anchor::BottomRight)
                        .anchor(Anchor::TopRight)
                        .offset(point(px(0.), px(4.)))
                        .child(menu),
                )
                .with_priority(1),
            ),
        )
    }

    fn images(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let (used, _) = docker::in_use(&self.snap.containers);
        let rows: Vec<Div> = self
            .snap
            .images
            .iter()
            .enumerate()
            .map(|(i, img)| {
                let id = img.id.clone();
                let short = img.id.trim_start_matches("sha256:").chars().take(12).collect::<String>();
                let key = format!("rmi-{id}");
                row()
                    .when(i == 0, |d| d.border_t_0())
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(1.))
                            .child(div().truncate().font_weight(FontWeight::MEDIUM).child(img.tag.clone()))
                            .child(div().text_size(px(11.)).text_color(rgb(MUTED)).child(format!("{short} · criada {}", ago(img.created)))),
                    )
                    .when(used.contains(img.id.as_str()), |d| d.child(pill(SharedString::from(format!("use-{id}")), "Em uso", Kind::Ok)))
                    .child(div().w(px(80.)).flex_none().text_right().text_size(px(12.)).text_color(rgb(SUBTLE)).child(bytes(img.size.max(0) as u64)))
                    .child(div().w(px(96.)).flex_none().flex().justify_end().child(self.guarded(
                        key.clone(),
                        true,
                        icon_look(key, "trash", Tone::Danger, "Remover imagem"),
                        move |_| {
                            let id = id.clone();
                            // force untags every tag shown in the row; images used by a running container stay protected.
                            let opts = RemoveImageOptionsBuilder::new().force(true).build();
                            docker::run(|d| async move { d.remove_image(&id, Some(opts), None).await.map(drop) })
                        },
                        cx,
                    )))
            })
            .collect();
        let cards = if rows.is_empty() { vec![] } else { vec![card().children(rows)] };
        list_area("images", cards, "Nenhuma imagem.")
    }

    fn volumes(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let (_, used) = docker::in_use(&self.snap.containers);
        let rows: Vec<Div> = self
            .snap
            .volumes
            .iter()
            .enumerate()
            .map(|(i, v)| {
                let name = v.name.clone();
                let key = format!("rmv-{name}");
                row()
                    .when(i == 0, |d| d.border_t_0())
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(1.))
                            .child(div().truncate().font_weight(FontWeight::MEDIUM).child(v.name.clone()))
                            .child(div().text_size(px(11.)).text_color(rgb(MUTED)).child(format!("driver {}", v.driver))),
                    )
                    .when(used.contains(v.name.as_str()), |d| d.child(pill(SharedString::from(format!("vuse-{name}")), "Em uso", Kind::Ok)))
                    .child(div().w(px(96.)).flex_none().flex().justify_end().child(self.guarded(
                        key.clone(),
                        true,
                        icon_look(key, "trash", Tone::Danger, "Remover volume"),
                        move |_| {
                            let name = name.clone();
                            docker::run(|d| async move { d.remove_volume(&name, None::<RemoveVolumeOptions>).await })
                        },
                        cx,
                    )))
            })
            .collect();
        let cards = if rows.is_empty() { vec![] } else { vec![card().children(rows)] };
        list_area("volumes", cards, "Nenhum volume.")
    }

    fn bottom_panel(&self, cx: &mut Context<Self>) -> Option<Div> {
        let (_, name) = self.panel.as_ref()?;
        let tab = |id: &'static str, label: &'static str, which: PanelTab, cx: &mut Context<Self>| {
            segment(id, label, self.panel_tab == which).on_click(cx.listener(move |this, _, _, cx| {
                this.panel_tab = which;
                if which == PanelTab::Details {
                    this.load_details(cx);
                }
                cx.notify();
            }))
        };
        let body = match self.panel_tab {
            PanelTab::Logs => self.logs_body(cx).into_any_element(),
            PanelTab::Details => self.details_body().into_any_element(),
        };
        let header = div()
            .flex()
            .items_center()
            .gap_3()
            .px_4()
            .py_2p5()
            .child(segmented().child(tab("tab-logs", "Logs", PanelTab::Logs, cx)).child(tab("tab-details", "Detalhes", PanelTab::Details, cx)))
            .child(div().flex_1().min_w_0().truncate().font_weight(FontWeight::SEMIBOLD).child(name.clone()))
            .when(self.panel_tab == PanelTab::Logs, |d| {
                d.child(icon_button("copy-logs", "copy", Tone::Secondary).tooltip(tip("Copiar logs")).on_click(cx.listener(|this, _, _, cx| {
                    let text = this.logs.iter().map(|l| l.as_ref()).collect::<Vec<&str>>().join("\n");
                    cx.write_to_clipboard(ClipboardItem::new_string(text));
                })))
            })
            .child(icon_button("close-panel", "close", Tone::Secondary).tooltip(tip("Fechar")).on_click(cx.listener(|this, _, _, cx| this.close_panel(cx))));
        Some(div().flex_none().px_5().pb_4().child(card().h(px(320.)).child(header).child(body)))
    }

    fn logs_body(&self, cx: &mut Context<Self>) -> Div {
        div().flex_1().min_h_0().px_4().pb_3().font_family(MONO).text_size(px(12.)).text_color(rgb(SUBTLE)).child(
            uniform_list(
                "log-lines",
                self.logs.len(),
                cx.processor(|this, range: std::ops::Range<usize>, _, _| {
                    range.map(|i| div().whitespace_nowrap().child(this.logs[i].clone())).collect()
                }),
            )
            // Long lines scroll horizontally instead of being clipped (monospace: longest = widest).
            .with_horizontal_sizing_behavior(ListHorizontalSizingBehavior::Unconstrained)
            .with_width_from_item(self.logs.iter().enumerate().max_by_key(|(_, l)| l.len()).map(|(i, _)| i))
            .track_scroll(&self.log_scroll)
            .size_full(),
        )
    }

    /// CPU and memory charts for the container open in the panel (none while it isn't running).
    fn usage_charts(&self) -> Option<Div> {
        let h = self.history.get(&self.panel.as_ref()?.0).filter(|h| !h.is_empty())?;
        let chart = |title: &str, now: String, values: Vec<f32>, max: f32, color: u32| {
            div()
                .flex_1()
                .min_w_0()
                .child(
                    div()
                        .flex()
                        .justify_between()
                        .mb_1()
                        .text_color(rgb(MUTED))
                        .child(title.to_string())
                        .child(div().text_color(rgb(SUBTLE)).child(now)),
                )
                .child(spark(&values, max, HISTORY_LEN, 48., color).w_full())
        };
        let cpu: Vec<f32> = h.iter().map(|s| s.0).collect();
        let mem: Vec<f32> = h.iter().map(|s| s.1 as f32).collect();
        let (cpu_max, mem_max) = (cpu.iter().copied().fold(5., f32::max), mem.iter().copied().fold(1., f32::max));
        let last = h.back()?;
        Some(
            div()
                .flex()
                .gap_6()
                .pt_1()
                .pb_3()
                .child(chart("CPU", percent(last.0 as f64), cpu, cpu_max, ACCENT))
                .child(chart("Memória", bytes(last.1), mem, mem_max, LINK)),
        )
    }

    fn details_body(&self) -> Stateful<Div> {
        let body = div().id("details").flex_1().min_h_0().overflow_y_scroll().px_4().pb_3().text_size(px(12.));
        match &self.details {
            None => body.text_color(rgb(MUTED)).child("Carregando…"),
            Some(Err(e)) => body.text_color(rgb(RED)).child(e.clone()),
            Some(Ok(d)) => body
                .children(self.usage_charts())
                .children(d.rows.iter().map(|(k, v)| {
                    div()
                        .flex()
                        .gap_3()
                        .py_0p5()
                        .child(div().w(px(150.)).flex_none().text_color(rgb(MUTED)).child(*k))
                        .child(div().flex_1().min_w_0().child(v.clone()))
                }))
                .children(d.sections.iter().filter(|(_, items)| !items.is_empty()).map(|(title, items)| {
                    div()
                        .mt_3()
                        .child(div().mb_1().font_weight(FontWeight::SEMIBOLD).text_color(rgb(SUBTLE)).child(*title))
                        .children(items.iter().map(|i| div().font_family(MONO).child(i.clone())))
                })),
        }
    }
}

impl Render for Doca {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let body = match self.tab {
            Tab::Containers => self.containers(cx),
            Tab::Images => self.images(cx),
            Tab::Volumes => self.volumes(cx),
        };
        let panel = if self.tab == Tab::Containers { self.bottom_panel(cx) } else { None };
        div()
            .relative()
            .size_full()
            .flex()
            .bg(rgb(BG))
            .text_color(rgb(TEXT))
            .font_family(FONT)
            .text_size(px(13.))
            .child(self.rail(cx))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .flex()
                    .flex_col()
                    .child(self.header(cx))
                    .children(self.banners(cx))
                    .child(body)
                    .children(panel),
            )
            .children(self.error_dialog(cx))
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Guard {
    Idle,
    Confirm,
    Busy,
}

fn icon_look(id: String, name: &'static str, tone: Tone, label: &'static str) -> impl FnOnce(Guard) -> Stateful<Div> {
    let id = SharedString::from(id);
    move |g| match g {
        Guard::Idle => icon_button(id, name, tone).tooltip(tip(label)),
        Guard::Busy => icon_button(id, name, tone).opacity(0.4).cursor_default(),
        Guard::Confirm => text_button(id, None, "Confirmar?", Tone::Danger).h(px(26.)).bg(rgb(RED_BG)),
    }
}

fn text_look(id: impl Into<SharedString>, icon_name: Option<&'static str>, label: &'static str, tone: Tone) -> impl FnOnce(Guard) -> Stateful<Div> {
    let id = id.into();
    move |g| match g {
        Guard::Idle => text_button(id, icon_name, label, tone),
        Guard::Busy => text_button(id, icon_name, label, tone).opacity(0.5).cursor_default(),
        Guard::Confirm => text_button(id, None, "Confirmar?", Tone::Danger).bg(rgb(RED_BG)),
    }
}

fn menu_item(id: String, icon_name: &'static str, label: &'static str, color: u32) -> Stateful<Div> {
    div()
        .id(SharedString::from(id))
        .flex()
        .items_center()
        .gap_2()
        .px_2()
        .py_1p5()
        .rounded_md()
        .cursor_pointer()
        .hover(|s| s.bg(rgb(HOVER)))
        .text_color(rgb(color))
        .child(icon(icon_name, color).size(px(15.)))
        .child(label)
}

fn segmented() -> Div {
    div().flex().flex_none().p(px(2.)).rounded_lg().bg(rgb(CARD)).border_1().border_color(rgb(BORDER))
}

fn segment(id: &'static str, label: &'static str, active: bool) -> Stateful<Div> {
    div()
        .id(id)
        .px_3()
        .py_1()
        .rounded_md()
        .cursor_pointer()
        .text_size(px(12.))
        .text_color(rgb(if active { TEXT } else { MUTED }))
        .when(active, |d| d.bg(rgb(HOVER)))
        .child(label)
}

fn notify_crash(id: &str, name: &str, exit_code: &str, cx: &mut App) {
    cx.show_system_notification(SystemNotification {
        tag: id.to_string().into(),
        title: format!("{name} parou com erro").into(),
        body: format!("Saiu com código {exit_code}. Clique para ver os logs.").into(),
        actions: vec![],
    });
}

/// Title and, for common Docker failures, a plain-language hint for the error dialog.
fn explain_error(e: &str) -> (&'static str, Option<String>) {
    let lower = e.to_lowercase();
    if lower.contains("port is already allocated") || lower.contains("address already in use") || lower.contains("bind for") {
        let port = e.split("Bind for").nth(1).and_then(|r| r.split_whitespace().next()).and_then(|a| a.rsplit(':').next());
        let which = port.map(|p| format!("A porta {p}")).unwrap_or_else(|| "Uma porta".into());
        return (
            "Porta em uso",
            Some(format!("{which} já está ocupada por outro programa ou container. Pare quem a usa ou mude a porta publicada.")),
        );
    }
    if lower.contains("no such container") {
        return ("Container não encontrado", Some("Ele provavelmente já foi removido.".into()));
    }
    ("Não foi possível concluir a ação", None)
}

fn row() -> Div {
    div()
        .flex()
        .items_center()
        .gap_3()
        .px_4()
        .py(px(9.))
        .border_t_1()
        .border_color(rgb(DIVIDER))
        .hover(|s| s.bg(rgb(ROW_HOVER)))
}

fn banner(text: String, kind: Kind) -> Div {
    let (fg, bg, border) = if kind == Kind::Warn { (AMBER, AMBER_BG, 0x5a4314) } else { (RED, RED_BG, 0x5a1f28) };
    div()
        .flex()
        .flex_none()
        .items_center()
        .gap_3()
        .mx_5()
        .mb_3()
        .px_4()
        .py_2p5()
        .rounded_lg()
        .bg(rgb(bg))
        .border_1()
        .border_color(rgb(border))
        .text_color(rgb(fg))
        .text_size(px(12.))
        .child(div().flex_1().child(text))
}

fn list_area(id: &'static str, cards: Vec<Div>, empty: &'static str) -> Stateful<Div> {
    div()
        .id(id)
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .px_5()
        .pb_4()
        .flex()
        .flex_col()
        .gap_4()
        .when(cards.is_empty(), |d| d.child(div().py_10().text_center().text_color(rgb(MUTED)).child(empty)))
        .children(cards)
}

fn is_live(state: &str) -> bool {
    matches!(state, "running" | "restarting" | "paused")
}

fn ago(unix: i64) -> String {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
    match (now - unix).max(0) {
        s if s < 3600 => format!("há {} min", s / 60),
        s if s < 86_400 => format!("há {} h", s / 3600),
        s if s < 86_400 * 60 => format!("há {} dias", s / 86_400),
        s => format!("há {} meses", s / (86_400 * 30)),
    }
}

fn main() {
    application().with_assets(ui::Assets).run(|cx: &mut App| {
        if let Err(e) = cx.text_system().add_fonts(vec![Cow::Borrowed(include_bytes!("../assets/InterVariable.ttf"))]) {
            eprintln!("doca: fonte Inter não carregou ({e}); usando a fonte padrão");
        }
        // Windows needs an app identity (AppUserModelID) to show toast notifications.
        cx.set_app_identity("doca.docker-manager", "doca");
        // DOCA_OFFSCREEN=1: the window opens without taking focus, so a test script can move it
        // off-screen and take screenshots without disturbing the user's desktop.
        let offscreen = std::env::var_os("DOCA_OFFSCREEN").is_some();
        let bounds = Bounds::centered(None, size(px(1280.), px(800.)), cx);
        let window = cx.open_window(
            WindowOptions {
                // Opens maximized; `bounds` is the size the window returns to when un-maximized.
                window_bounds: Some(WindowBounds::Maximized(bounds)),
                titlebar: Some(TitlebarOptions { title: Some("doca".into()), ..Default::default() }),
                focus: !offscreen,
                ..Default::default()
            },
            |_, cx| cx.new(Doca::new),
        );
        let (tray_tx, mut tray_rx) = tokio::sync::mpsc::unbounded_channel();
        tray::start(tray_tx);
        cx.spawn(async move |cx| {
            while let Some(event) = tray_rx.recv().await {
                if matches!(event, tray::Event::QuitAndStopDocker) {
                    tray::hide_main_window();
                    let _ = docker::stop_engine().await;
                }
                let _ = cx.update(|cx| {
                    tray::remove();
                    cx.quit();
                });
            }
        })
        .detach();
        cx.spawn(async move |cx| match window.await {
            Ok(handle) => cx.update(|cx| {
                let _ = handle.update(cx, |_, window, cx| {
                    if let Ok(RawWindowHandle::Win32(h)) = window.window_handle().map(|h| h.as_raw()) {
                        tray::set_main_window(h.hwnd.get());
                    }
                    // The X button only hides doca into the tray; "Sair" in the tray menu really quits.
                    window.on_window_should_close(cx, |_, _| {
                        tray::hide_main_window();
                        false
                    });
                    // Started with Windows: stay in the tray until the user opens it.
                    if std::env::args().any(|a| a == "--background") {
                        tray::hide_main_window();
                    }
                });
                // Clicking a crash notification brings the window up on that container's logs.
                cx.on_system_notification_response(move |response, cx| {
                    let _ = handle.update(cx, |this, window, cx| {
                        tray::show_main_window();
                        window.activate_window();
                        this.show_crashed(response.tag.to_string(), cx);
                    });
                });
            }),
            // No console in release builds: if the window can't open, exit instead of lingering invisibly.
            Err(_) => cx.update(|cx| cx.quit()),
        })
        .detach();
        cx.on_window_closed(|cx, _| cx.quit()).detach();
        if !offscreen {
            cx.activate(true);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::explain_error;

    #[test]
    fn explains_port_conflicts() {
        let e = "Docker responded with status code 500: failed to set up container networking: Bind for 0.0.0.0:3306 failed: port is already allocated";
        let (title, hint) = explain_error(e);
        assert_eq!(title, "Porta em uso");
        assert!(hint.unwrap().contains("3306"));
        assert!(explain_error("boom").1.is_none());
    }
}

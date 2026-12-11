<p align="center">
  <img src="assets/doca.png" width="96" alt="doca">
</p>

<h1 align="center">doca</h1>

Gerenciador de containers Docker para Windows, leve e rápido. Escrito em Rust com [gpui](https://crates.io/crates/gpui) (a interface gráfica do editor Zed), sem Electron e sem navegador embutido, para usar bem menos memória que o Docker Desktop.

O doca **não substitui o Docker**: ele conversa com o engine que já está instalado (o do Docker Desktop, por exemplo) e oferece uma janela simples para o dia a dia.

## O que ele faz

- **Containers**: lista agrupada por projeto compose, com busca e filtro (Todos / Rodando / Parados). Iniciar, parar, reiniciar, retomar (se pausado), remover, abrir um terminal (console com `docker exec`) e abrir `localhost:porta` com um clique. Botões "Iniciar tudo" e "Parar tudo" por projeto.
- **Uso em tempo real**: CPU e memória de cada container, com minigráfico na linha e gráficos dos últimos 6 minutos no painel de detalhes.
- **Logs** ao vivo (com as cores ANSI removidas e botão de copiar) e **Detalhes** do container (estado, portas, volumes, comando…).
- **Imagens**: listar, baixar (com barra de progresso), remover e limpar as sem tag. Ao digitar no campo de baixar, o doca **sugere imagens do Docker Hub** (oficiais primeiro) e, depois do `:`, **lista as tags disponíveis** com o tamanho de cada uma. Outros registries seguem funcionando digitando o nome completo.
- **Volumes**: listar e remover, indicando quais estão em uso.
- **Notificações** do Windows quando um container cai com erro. Clicar na notificação abre os logs dele.
- **Inicia o Docker junto**: se o Docker estiver desligado ao abrir o doca, ele o liga (sem abrir a janela do Docker Desktop). Também há um botão para **parar o Docker** e liberar memória.
- **Ícone na bandeja**: fechar a janela (X) só a esconde; o doca continua vigiando o Docker. Abrir o doca de novo não cria outra cópia: ele só traz a janela da que já está rodando. Clique no ícone para abrir; botão direito para *Sair* ou *Sair e parar o Docker*.
- **Erros legíveis**: um diálogo mostra a mensagem completa (com botão de copiar) e explica os casos comuns, como porta já em uso.
- **Aviso de nova versão**: ao abrir, confere as releases do GitHub e avisa se houver uma mais nova.

## Instalar

1. Baixe o `doca-setup-X.Y.Z.exe` mais recente em [Releases](https://github.com/GabrielEcher/doca/releases).
2. Execute. A instalação é por usuário, **não pede administrador** e instala em `%LOCALAPPDATA%\Programs\doca`.
3. Opcionalmente marque *atalho na área de trabalho* e *abrir ao entrar no Windows* (nesse caso o doca abre direto na bandeja).

Requisitos: Windows 10/11 e Docker (Docker Desktop com WSL2, ou outro engine acessível pelo contexto ativo do `docker`). Para o botão de terminal e para iniciar/parar o Docker Desktop, o comando `docker` precisa estar no `PATH`.

## Compilar do código-fonte

Você precisa de:

- [Rust](https://rustup.rs) (edition 2024, toolchain recente) com o alvo MSVC;
- Visual Studio Build Tools (carga de trabalho "Desenvolvimento para desktop com C++").

```powershell
cargo run              # abre o doca em modo debug
cargo test             # roda os testes
cargo build --release  # gera target\release\doca.exe
```

## Gerar o instalador

Usa o [Inno Setup 6](https://jrsoftware.org/isinfo.php) (`winget install JRSoftware.InnoSetup`).

```powershell
.\installer\build.ps1
```

O script lê a versão do `Cargo.toml`, compila em release e cria `target\installer\doca-setup-<versão>.exe`.

> O `AppId` em `installer/doca.iss` **nunca deve mudar**: é ele que faz um instalador novo atualizar a instalação antiga em vez de criar outra.

## Publicar uma nova versão

1. Aumente `version` no `Cargo.toml`.
2. Rode `.\installer\build.ps1`.
3. No GitHub, crie uma release com a tag `vX.Y.Z` **anexando o `doca-setup-X.Y.Z.exe`**:

   ```powershell
   gh release create vX.Y.Z target\installer\doca-setup-X.Y.Z.exe --title "doca X.Y.Z" --notes "O que mudou"
   ```

Quem já usa o doca verá o aviso na próxima vez que abrir. O botão **Baixar** do aviso baixa direto o `.exe` anexado (ou abre a página da release se não houver anexo). O doca nunca instala nada sozinho. A consulta usa `curl.exe` (já vem no Windows) na API pública do GitHub, então o repositório precisa ser público.

## Como o código está organizado

| Arquivo | Papel |
|---|---|
| `src/main.rs` | A janela (`Doca`) e as telas: containers, imagens, volumes, painel de logs/detalhes, avisos e diálogo de erro. |
| `src/docker.rs` | Tudo que fala com o Docker via [bollard](https://crates.io/crates/bollard): listar, estatísticas, logs, eventos, baixar imagem, iniciar/parar o engine. |
| `src/ui.rs` | Tema (cores), ícones SVG e peças reutilizáveis: botões, etiquetas, cartões, minigráficos. |
| `src/text_field.rs` | Campo de texto de uma linha (busca e "baixar imagem"). |
| `src/tray.rs` | Ícone na bandeja via API do Windows (o gpui não tem). |
| `src/update.rs` | Verificação de nova versão. |
| `src/hub.rs` | Sugestões de imagens e tags do Docker Hub. |
| `src/net.rs` | GET de internet (via `curl.exe`) usado pelo aviso de versão e pelas sugestões. |
| `assets/` | Fonte Inter, logo e ícone do executável. |
| `installer/` | Script do Inno Setup e `build.ps1`. |

Ideias principais para quem vai mexer:

- A interface é **redesenhada sempre que o estado muda**: altere um campo de `Doca` e chame `cx.notify()`.
- Chamadas ao Docker rodam num runtime `tokio` próprio (`docker::run`) e devolvem um *future* que a interface aguarda sem travar.
- A lista é atualizada a cada 3 s (CPU/memória) e também quando chega um **evento** do Docker (iniciar, parar, crash), então mudanças aparecem na hora.
- Os comentários `ponytail:` no código marcam atalhos conscientes, com o limite deles e o que fazer se precisarem crescer.

## Licenças

O doca é distribuído sob a licença MIT (ver `LICENSE`).

A fonte [Inter](https://rsms.me/inter/) é distribuída sob a SIL Open Font License (ver `assets/Inter-LICENSE`).

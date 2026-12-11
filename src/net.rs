//! Acesso à internet: um GET simples, sem dependência de cliente HTTP.

/// Baixa `url` e devolve o corpo como texto (`None` se falhar). Bloqueia por até 10 s: chame de uma thread
/// em segundo plano. Usa o curl.exe, que já vem com o Windows 10+.
pub fn get(url: &str) -> Option<String> {
    use std::os::windows::process::CommandExt;
    let out = std::process::Command::new("curl.exe")
        .args(["-sSL", "--max-time", "10", "-H", "User-Agent: doca", url])
        .creation_flags(0x0800_0000) // CREATE_NO_WINDOW: sem piscar um console
        .output()
        .ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

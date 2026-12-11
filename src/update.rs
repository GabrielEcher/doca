//! Verificação de "nova versão disponível" nas releases do GitHub do doca.

/// Última release do doca no GitHub; cada release deve ter o instalador anexado.
const LATEST_RELEASE_API: &str = "https://api.github.com/repos/GabrielEcher/doca/releases/latest";

/// Uma versão nova encontrada: o número e o link (instalador anexado ou página da release).
pub struct Update {
    pub version: String,
    pub page: String,
}

/// A última release, se for mais nova que esta versão. Bloqueia (curl, até 10 s): chame de uma thread em segundo plano.
pub fn check() -> Option<Update> {
    use std::os::windows::process::CommandExt;
    if LATEST_RELEASE_API.is_empty() {
        return None;
    }
    // O curl.exe vem com o Windows 10+, então não é preciso uma dependência de cliente HTTP.
    let out = std::process::Command::new("curl.exe")
        .args(["-sSL", "--max-time", "10", "-H", "User-Agent: doca", "-H", "Accept: application/vnd.github+json", LATEST_RELEASE_API])
        .creation_flags(0x0800_0000)
        .output()
        .ok()?;
    parse(&String::from_utf8_lossy(&out.stdout), env!("CARGO_PKG_VERSION"))
}

/// Lê a resposta do GitHub. Devolve `Some` só se a versão for mais nova que `current`.
fn parse(json: &str, current: &str) -> Option<Update> {
    let release: serde_json::Value = serde_json::from_str(json).ok()?;
    let tag = release["tag_name"].as_str()?;
    let version = tag.trim_start_matches('v');
    // Vai direto ao download do instalador quando há um anexado; senão, à página da release.
    let installer = release["assets"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|a| a["name"].as_str().is_some_and(|n| n.ends_with(".exe")))
        .and_then(|a| a["browser_download_url"].as_str());
    let page = installer.or(release["html_url"].as_str()).unwrap_or_default();
    newer(version, current).then(|| Update { version: version.into(), page: page.into() })
}

/// "0.10.0" > "0.9.2": compara os números separados por ponto, não o texto.
fn newer(latest: &str, current: &str) -> bool {
    let nums = |v: &str| v.split('.').map(|p| p.parse::<u32>().unwrap_or(0)).collect::<Vec<_>>();
    nums(latest) > nums(current)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compares_versions_numerically() {
        assert!(newer("0.10.0", "0.9.2"));
        assert!(newer("1.0.0", "0.1.0"));
        assert!(!newer("0.1.0", "0.1.0"));
        assert!(!newer("0.1.0", "0.2.0"));
    }

    #[test]
    fn reads_a_github_release() {
        let json = r#"{"tag_name":"v0.2.0","html_url":"https://example.test/r/v0.2.0"}"#;
        let up = parse(json, "0.1.0").unwrap();
        assert_eq!((up.version.as_str(), up.page.as_str()), ("0.2.0", "https://example.test/r/v0.2.0"));
        assert!(parse(json, "0.2.0").is_none());
        let with_installer = r#"{"tag_name":"v0.2.0","html_url":"https://example.test/r","assets":[
            {"name":"notes.txt","browser_download_url":"https://example.test/notes.txt"},
            {"name":"doca-setup-0.2.0.exe","browser_download_url":"https://example.test/doca-setup-0.2.0.exe"}]}"#;
        assert_eq!(parse(with_installer, "0.1.0").unwrap().page, "https://example.test/doca-setup-0.2.0.exe");
        assert!(parse("not json", "0.1.0").is_none());
    }
}

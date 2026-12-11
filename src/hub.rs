//! Sugestões do Docker Hub para o campo "baixar imagem": busca por nome e lista de tags
//! (API pública, sem login). Só cobre o Docker Hub; outros registries (ghcr.io, quay.io…) seguem
//! funcionando digitando o nome completo.

use serde_json::Value;

use crate::{net, ui::bytes};

/// Uma sugestão para o usuário clicar.
pub struct Hit {
    /// O que vai para o campo ao clicar ("postgres:" para um nome, "postgres:16" para uma tag).
    pub fill: String,
    pub title: String,
    /// Texto secundário: estrelas (nome) ou tamanho (tag).
    pub note: String,
    /// Imagem oficial do Docker Hub.
    pub official: bool,
}

/// O que o texto do campo está pedindo.
#[derive(Debug, PartialEq)]
enum Query<'a> {
    /// "postgr": procurar imagens com esse nome.
    Search(&'a str),
    /// "postgres:16": listar as tags de `repo` que contêm `filter`.
    Tags { repo: &'a str, filter: &'a str },
}

/// Interpreta o texto; `None` quando não dá para consultar o Docker Hub (vazio, caracteres estranhos,
/// registry de outro endereço como "ghcr.io/…" ou "localhost:5000/…"). Os caracteres aceitos também
/// garantem que o texto é seguro para entrar na URL.
fn parse_query(text: &str) -> Option<Query<'_>> {
    let text = text.trim();
    if text.is_empty() || text.len() > 200 || !text.chars().all(|c| c.is_ascii_alphanumeric() || "._-/:".contains(c)) {
        return None;
    }
    if let Some((first, _)) = text.split_once('/')
        && (first.contains(['.', ':']) || first == "localhost")
    {
        return None;
    }
    match text.split_once(':') {
        None => Some(Query::Search(text)),
        Some((repo, filter)) => {
            let bad_repo = repo.is_empty() || repo.starts_with('/') || repo.ends_with('/') || repo.matches('/').count() > 1;
            (!bad_repo && !filter.contains(['/', ':'])).then_some(Query::Tags { repo, filter })
        }
    }
}

/// Sugestões para o texto do campo (vazio se não houver nada ou se a consulta falhar).
/// Bloqueia na rede: chame de uma thread em segundo plano.
pub fn suggest(text: &str) -> Vec<Hit> {
    match parse_query(text) {
        Some(Query::Search(q)) => net::get(&format!("https://hub.docker.com/v2/search/repositories/?query={q}&page_size=15"))
            .map(|json| parse_search(&json))
            .unwrap_or_default(),
        Some(Query::Tags { repo, filter }) => {
            // Imagens oficiais ficam no espaço "library".
            let path = if repo.contains('/') { repo.to_string() } else { format!("library/{repo}") };
            net::get(&format!("https://hub.docker.com/v2/repositories/{path}/tags?page_size=100&ordering=last_updated&name={filter}"))
                .map(|json| parse_tags(&json, repo, filter))
                .unwrap_or_default()
        }
        None => vec![],
    }
}

/// Resultado da busca: oficiais primeiro, depois por estrelas; no máximo 6.
fn parse_search(json: &str) -> Vec<Hit> {
    let Ok(v) = serde_json::from_str::<Value>(json) else { return vec![] };
    let mut found: Vec<(bool, u64, String)> = v["results"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|r| {
            let name = r["repo_name"].as_str()?.to_string();
            Some((r["is_official"].as_bool().unwrap_or(false), r["star_count"].as_u64().unwrap_or(0), name))
        })
        .collect();
    found.sort_by(|a, b| b.0.cmp(&a.0).then(b.1.cmp(&a.1)));
    found
        .into_iter()
        .take(6)
        .map(|(official, stars, name)| Hit { fill: format!("{name}:"), note: format!("★ {}", compact(stars)), title: name, official })
        .collect()
}

/// Tags de `repo`: `latest` no topo, depois as versões simples ("17", "16.9"…) da mais nova para a mais antiga,
/// depois as variantes ("16-alpine"…) na ordem da API (a mais recente primeiro); no máximo 8.
fn parse_tags(json: &str, repo: &str, filter: &str) -> Vec<Hit> {
    let Ok(v) = serde_json::from_str::<Value>(json) else { return vec![] };
    let mut tags: Vec<(String, u64)> = v["results"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|t| Some((t["name"].as_str()?.to_string(), t["full_size"].as_u64().unwrap_or(0))))
        .collect();
    let plain = |n: &str| n.chars().all(|c| c.is_ascii_digit() || c == '.');
    let version = |n: &str| n.split('.').map(|p| p.parse::<u32>().unwrap_or(0)).collect::<Vec<_>>();
    // sort_by é estável: as variantes mantêm a ordem que a API deu.
    tags.sort_by(|a, b| match (plain(&a.0), plain(&b.0)) {
        (true, true) => version(&b.0).cmp(&version(&a.0)),
        (true, false) => std::cmp::Ordering::Less,
        (false, true) => std::cmp::Ordering::Greater,
        (false, false) => std::cmp::Ordering::Equal,
    });
    if let Some(i) = tags.iter().position(|t| t.0 == "latest") {
        let latest = tags.remove(i);
        tags.insert(0, latest);
    } else if filter.is_empty() && !tags.is_empty() {
        // A "latest" é o que o Docker baixa quando não há tag; nem sempre está entre as 30 mais novas.
        tags.insert(0, ("latest".into(), 0));
    }
    tags.into_iter()
        .take(8)
        .map(|(name, size)| Hit {
            fill: format!("{repo}:{name}"),
            note: if size > 0 { bytes(size) } else { "padrão".into() },
            title: name,
            official: false,
        })
        .collect()
}

/// 15069 → "15,1 mil", 2300000 → "2,3 mi".
fn compact(n: u64) -> String {
    let (value, unit) = match n {
        0..1000 => return n.to_string(),
        1000..1_000_000 => (n as f64 / 1e3, "mil"),
        _ => (n as f64 / 1e6, "mi"),
    };
    format!("{value:.1} {unit}").replace('.', ",")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_what_the_field_asks_for() {
        assert_eq!(parse_query("postgr"), Some(Query::Search("postgr")));
        assert_eq!(parse_query(" postgres: "), Some(Query::Tags { repo: "postgres", filter: "" }));
        assert_eq!(parse_query("bitnami/redis:7"), Some(Query::Tags { repo: "bitnami/redis", filter: "7" }));
        // Outros registries, texto estranho e nomes malformados não consultam o Docker Hub.
        assert_eq!(parse_query("ghcr.io/foo/bar:1"), None);
        assert_eq!(parse_query("localhost:5000/x"), None);
        assert_eq!(parse_query("a b"), None);
        assert_eq!(parse_query("redis@sha256:abc"), None);
        assert_eq!(parse_query(":16"), None);
        assert_eq!(parse_query("a/b/c:1"), None);
        assert_eq!(parse_query(""), None);
    }

    #[test]
    fn ranks_official_images_first() {
        let json = r#"{"results":[
            {"repo_name":"someone/postgr","is_official":false,"star_count":900},
            {"repo_name":"postgres","is_official":true,"star_count":15069},
            {"repo_name":"other/postgres","is_official":false,"star_count":2300}]}"#;
        let hits = parse_search(json);
        let names: Vec<&str> = hits.iter().map(|h| h.title.as_str()).collect();
        assert_eq!(names, ["postgres", "other/postgres", "someone/postgr"]);
        assert!(hits[0].official && !hits[1].official);
        assert_eq!(hits[0].fill, "postgres:");
        assert_eq!(hits[0].note, "★ 15,1 mil");
        assert!(parse_search("não é json").is_empty());
    }

    #[test]
    fn puts_latest_first_in_the_tag_list() {
        let json = r#"{"results":[
            {"name":"16-alpine","full_size":118000000},
            {"name":"latest","full_size":160000000}]}"#;
        let hits = parse_tags(json, "postgres", "");
        assert_eq!(hits[0].fill, "postgres:latest");
        assert_eq!(hits[1].fill, "postgres:16-alpine");
        assert_eq!(hits[1].note, "112,5 MB");
        // Versões simples vêm antes das variantes, da mais nova para a mais antiga.
        let json = r#"{"results":[{"name":"16-alpine"},{"name":"16"},{"name":"17.2"},{"name":"17"},{"name":"latest"}]}"#;
        let order: Vec<String> = parse_tags(json, "postgres", "").into_iter().map(|h| h.title).collect();
        assert_eq!(order, ["latest", "17.2", "17", "16", "16-alpine"]);
        // Sem "latest" na página e sem filtro, ela ainda é oferecida (é o padrão do Docker).
        let hits = parse_tags(r#"{"results":[{"name":"16","full_size":1}]}"#, "postgres", "");
        assert_eq!(hits[0].fill, "postgres:latest");
        // Com filtro, só o que a API devolveu.
        assert_eq!(parse_tags(r#"{"results":[{"name":"16","full_size":1}]}"#, "postgres", "16").len(), 1);
    }
}

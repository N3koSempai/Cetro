//! Lista de instancias SearXNG de searx.space: filtro, orden y formato de caché.
//! Lógica pura, sin red ni disco (ver docs/searxng.md §2 y §4).

use crate::i18n::{tr, trf};
use serde_json::{json, Value};

/// Antigüedad a partir de la cual la lista se refresca.
pub const TTL_SECS: u64 = 24 * 60 * 60;

#[derive(Clone, Debug, PartialEq)]
pub struct Instance {
    /// URL base, siempre `https://…/` (terminada en `/`).
    pub url: String,
    pub success: f64,
    pub median_s: f64,
    pub uptime_month: f64,
    pub engines: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct List {
    pub fetched_at: u64,
    /// Ordenadas de mejor a peor.
    pub instances: Vec<Instance>,
}

impl List {
    pub fn is_stale(&self, now: u64) -> bool {
        // Una marca en el futuro (reloj cambiado) también cuenta como caducada.
        now < self.fetched_at || now - self.fetched_at >= TTL_SECS
    }
}

fn valid_base(url: &str) -> bool {
    url.strip_prefix("https://").is_some_and(|rest| {
        rest.ends_with('/')
            && !rest.starts_with('/')
            && !rest.contains(['?', '#', '@', ' '])
    })
}

/// Filtro estricto: cualquier dato ausente o desconocido excluye (se falla cerrado).
fn is_eligible(url: &str, v: &Value) -> bool {
    let grade = |k: &str| v[k]["grade"].as_str();
    valid_base(url)
        && v["network_type"].as_str() == Some("normal")
        // Debe estar presente y ser `null`.
        && v.get("error").is_some_and(Value::is_null)
        && v["analytics"].as_bool() == Some(false)
        && grade("http") == Some("A+")
        && grade("tls") == Some("A+")
        && grade("html") == Some("V")
}

/// Instancia elegible **y** con búsqueda funcionando según el sondeo de searx.space.
fn parse_instance(url: &str, v: &Value) -> Option<Instance> {
    if !is_eligible(url, v) {
        return None;
    }
    let search = &v["timing"]["search"];
    let success = search["success_percentage"].as_f64().filter(|s| *s > 0.0)?;
    Some(Instance {
        url: url.to_string(),
        success,
        median_s: search["all"]["median"].as_f64()?,
        uptime_month: v["uptime"]["uptimeMonth"].as_f64()?,
        engines: search["working_engines"].as_u64().unwrap_or(0),
    })
}

/// Mayor tasa de éxito; a igualdad, menor latencia, mayor disponibilidad y más motores.
fn sort(list: &mut [Instance]) {
    list.sort_by(|a, b| {
        b.success
            .total_cmp(&a.success)
            .then(a.median_s.total_cmp(&b.median_s))
            .then(b.uptime_month.total_cmp(&a.uptime_month))
            .then(b.engines.cmp(&a.engines))
    });
}

/// Interpreta `instances.json` de searx.space.
pub fn parse_source(bytes: &[u8], now: u64) -> Result<List, String> {
    let root: Value = serde_json::from_slice(bytes).map_err(|e| trf("invalid JSON: {error}", &[("error", &e.to_string())]))?;
    let all = root["instances"]
        .as_object()
        .ok_or_else(|| tr("the response has no “instances”"))?;
    let mut instances: Vec<Instance> = all.iter().filter_map(|(u, v)| parse_instance(u, v)).collect();
    if instances.is_empty() {
        return Err(tr("no instance meets the requirements"));
    }
    sort(&mut instances);
    Ok(List { fetched_at: now, instances })
}

pub fn to_cache(list: &List) -> String {
    let items: Vec<Value> = list
        .instances
        .iter()
        .map(|i| {
            json!({
                "url": i.url, "success": i.success, "median_search_s": i.median_s,
                "uptime_month": i.uptime_month, "working_engines": i.engines,
            })
        })
        .collect();
    json!({ "fetched_at": list.fetched_at, "instances": items }).to_string()
}

/// `None` si la caché está dañada o vacía.
pub fn from_cache(bytes: &[u8]) -> Option<List> {
    let root: Value = serde_json::from_slice(bytes).ok()?;
    let mut instances: Vec<Instance> = root["instances"]
        .as_array()?
        .iter()
        .filter_map(|v| {
            Some(Instance {
                url: v["url"].as_str().filter(|u| valid_base(u))?.to_string(),
                success: v["success"].as_f64()?,
                median_s: v["median_search_s"].as_f64()?,
                uptime_month: v["uptime_month"].as_f64()?,
                engines: v["working_engines"].as_u64()?,
            })
        })
        .collect();
    sort(&mut instances);
    (!instances.is_empty()).then_some(List {
        fetched_at: root["fetched_at"].as_u64()?,
        instances,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn good() -> Value {
        json!({
            "network_type": "normal", "error": null, "analytics": false,
            "http": {"grade": "A+"}, "tls": {"grade": "A+"}, "html": {"grade": "V"},
            "timing": {"search": {"success_percentage": 100.0, "all": {"median": 0.5}, "working_engines": 3}},
            "uptime": {"uptimeMonth": 99.0}
        })
    }

    #[test]
    fn instancia_completa_entra() {
        assert!(parse_instance("https://a.example/", &good()).is_some());
    }

    #[test]
    fn requisito_incumplido_o_ausente_excluye() {
        for (key, bad) in [
            ("network_type", json!("tor")),
            ("error", json!("timeout")),
            ("analytics", json!(true)),
            ("http", json!({"grade": "A"})),
            ("tls", json!({"grade": "?"})),
            ("html", json!({"grade": "F"})),
            ("timing", json!({"search": {"success_percentage": 0.0, "all": null}})),
            ("uptime", json!(null)),
        ] {
            let mut v = good();
            v[key] = bad;
            assert!(parse_instance("https://a.example/", &v).is_none(), "{key} inválido");
            v.as_object_mut().unwrap().remove(key);
            assert!(parse_instance("https://a.example/", &v).is_none(), "{key} ausente");
        }
        assert!(parse_instance("http://a.example/", &good()).is_none());
    }

    #[test]
    fn orden_y_cache() {
        let mut flaky = good();
        flaky["timing"]["search"] = json!({"success_percentage": 40.0, "all": {"median": 0.1}});
        let mut slow = good();
        slow["timing"]["search"]["all"]["median"] = json!(2.0);
        let src = json!({"instances": {
            "https://flaky.example/": flaky,
            "https://slow.example/": slow,
            "https://fast.example/": good(),
        }});
        let list = parse_source(src.to_string().as_bytes(), 1000).unwrap();
        let urls: Vec<_> = list.instances.iter().map(|i| i.url.as_str()).collect();
        assert_eq!(urls, ["https://fast.example/", "https://slow.example/", "https://flaky.example/"]);
        assert_eq!(from_cache(to_cache(&list).as_bytes()), Some(list));
    }

    #[test]
    fn lista_vacia_es_error() {
        assert!(parse_source(br#"{"instances":{}}"#, 0).is_err());
        assert!(from_cache(b"basura").is_none());
    }

    #[test]
    fn caducidad() {
        let l = List { fetched_at: 1000, instances: vec![] };
        assert!(!l.is_stale(1000 + TTL_SECS - 1));
        assert!(l.is_stale(1000 + TTL_SECS));
        assert!(l.is_stale(999));
    }
}

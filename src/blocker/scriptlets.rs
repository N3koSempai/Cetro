//! uBlock Origin's scriptlets, which block what network rules cannot (video ads served with the
//! video, for instance). They are published as ES modules: here they are joined into one script,
//! run in a bare JavaScript context (no page, no network) and read back as `adblock` resources.

use crate::i18n::{tr, trf};
use super::compile::TRUSTED;
use super::lists::{fetch, Fetched};
use gtk::glib;
use webkit6::javascriptcore::Context;

pub const ENTRY: &str = "https://raw.githubusercontent.com/gorhill/uBlock/master/src/js/resources/scriptlets.js";
const MAX_MODULES: usize = 100;

#[derive(Debug, Default, PartialEq)]
struct Module {
    /// (path, [(exported name, local name)])
    imports: Vec<(String, Vec<(String, String)>)>,
    exports: Vec<String>,
    body: String,
}

fn identifier(text: &str) -> String {
    text.chars().take_while(|c| c.is_alphanumeric() || *c == '_' || *c == '$').collect()
}

/// The `a` and `b as c` of an import or export list.
fn names(list: &str) -> Vec<(String, String)> {
    list.split(',')
        .map(str::trim)
        .filter(|n| !n.is_empty())
        .map(|n| match n.split_once(" as ") {
            Some((from, to)) => (from.trim().to_string(), to.trim().to_string()),
            None => (n.to_string(), n.to_string()),
        })
        .collect()
}

fn parse(source: &str) -> Module {
    let mut module = Module::default();
    let mut lines = source.lines();
    while let Some(line) = lines.next() {
        if line.starts_with("import ") || line.starts_with("import{") {
            let mut statement = line.to_string();
            while !statement.contains(['\'', '"']) {
                let Some(next) = lines.next() else { break };
                statement.push(' ');
                statement.push_str(next);
            }
            let Some(path) = statement.split(['\'', '"']).nth(1) else { continue };
            let wanted = statement
                .split_once('{')
                .and_then(|(_, rest)| rest.split_once('}'))
                .map_or_else(Vec::new, |(list, _)| names(list));
            module.imports.push((path.to_string(), wanted));
        } else if let Some(rest) = line.strip_prefix("export {") {
            let list = rest.split('}').next().unwrap_or_default();
            module.exports.extend(names(list).into_iter().map(|(name, _)| name));
        } else if let Some(rest) = line.strip_prefix("export ") {
            let declared = ["const ", "let ", "async function ", "function* ", "function ", "class "]
                .iter()
                .find_map(|keyword| rest.strip_prefix(keyword));
            if let Some(declared) = declared {
                module.exports.push(identifier(declared.trim_start()));
            }
            module.body.push_str(rest);
            module.body.push('\n');
        } else {
            module.body.push_str(line);
            module.body.push('\n');
        }
    }
    module
}

/// One script from modules already ordered so that each comes after what it imports. Each keeps its
/// own scope; what it exports goes to a shared object.
fn bundle(modules: &[Module]) -> String {
    let mut out = String::from("'use strict';\nconst shared = {};\n");
    for module in modules {
        out.push_str("(() => {\n");
        for (_, wanted) in &module.imports {
            for (name, local) in wanted {
                out.push_str(&format!("const {local} = shared.{name};\n"));
            }
        }
        out.push_str(&module.body);
        for name in &module.exports {
            out.push_str(&format!("shared.{name} = {name};\n"));
        }
        out.push_str("})();\n");
    }
    out.push_str(
        "JSON.stringify(shared.registeredScriptlets.map(s => ({ name: s.name, aliases: s.aliases || [], \
         dependencies: s.dependencies || [], trusted: !!s.requiresTrust, source: s.fn.toString() })));",
    );
    out
}

/// Downloads the entry module and everything it imports, in dependency order.
async fn download(entry: &str) -> Result<Vec<Module>, String> {
    // Depth first: a module is marked when visited, not when first named, or one named early could
    // end up after a module that needs it.
    let mut ordered = Vec::new();
    let mut visited: Vec<String> = Vec::new();
    let mut stack: Vec<(String, Option<Module>)> = vec![(entry.to_string(), None)];
    while let Some((url, module)) = stack.pop() {
        if let Some(module) = module {
            ordered.push(module);
            continue;
        }
        if visited.contains(&url) {
            continue;
        }
        if visited.len() >= MAX_MODULES {
            return Err(tr("too many modules"));
        }
        visited.push(url.clone());
        let Fetched::New { body, .. } = fetch(&url, None).await? else { return Err(trf("no content: {url}", &[("url", &url)])) };
        let module = parse(&body);
        let imported: Vec<String> = module
            .imports
            .iter()
            .map(|(path, _)| glib::Uri::resolve_relative(Some(&url), path, glib::UriFlags::NONE).map(String::from))
            .collect::<Result<_, _>>()
            .map_err(|e| e.to_string())?;
        stack.push((url, Some(module)));
        stack.extend(imported.into_iter().rev().map(|next| (next, None)));
    }
    Ok(ordered)
}

/// Runs the bundle and turns its result into the JSON `adblock` reads.
fn resources(script: &str) -> Result<String, String> {
    let context = Context::new();
    let value = context.evaluate(script);
    if let Some(exception) = context.exception() {
        return Err(trf("the scriptlets could not be read: {error}", &[("error", &format!("{:?}", exception.message()))]));
    }
    let json = value.ok_or(tr("no result"))?.to_str();
    let found: Vec<serde_json::Value> = serde_json::from_str(&json).map_err(|e| e.to_string())?;
    let resources: Vec<serde_json::Value> = found
        .iter()
        .filter_map(|s| {
            let name = s["name"].as_str()?;
            // Helpers end in ".fn" and are only ever dependencies.
            let mime = if name.ends_with(".fn") { "fn/javascript" } else { "application/javascript" };
            Some(serde_json::json!({
                "name": name,
                "aliases": s["aliases"],
                "kind": { "mime": mime },
                "content": glib::base64_encode(s["source"].as_str()?.as_bytes()).as_str(),
                "dependencies": s["dependencies"],
                "permission": if s["trusted"].as_bool() == Some(true) { TRUSTED } else { 0 },
            }))
        })
        .collect();
    if resources.is_empty() {
        return Err(tr("no scriptlets found").into());
    }
    serde_json::to_string(&resources).map_err(|e| e.to_string())
}

pub async fn load(entry: &str) -> Result<String, String> {
    resources(&bundle(&download(entry).await?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modules_are_joined_and_run() {
        let base = parse(
            "export const registeredScriptlets = [];\nexport const register = (fn, d) => {\n    d.fn = fn;\n    \
             registeredScriptlets.push(d);\n};\n",
        );
        let entry = parse(
            "import {\n    register as add,\n    registeredScriptlets,\n} from './base.js';\n\
             function helper() { return 1; }\nexport function hide(a) { helper(); }\n\
             add(helper, { name: 'helper.fn' });\n\
             add(hide, { name: 'hide.js', aliases: ['h.js'], dependencies: ['helper.fn'], requiresTrust: true });\n",
        );
        assert_eq!(entry.imports[0].0, "./base.js");
        assert_eq!(entry.exports, ["hide"]);
        let json = resources(&bundle(&[base, entry])).unwrap();
        let read: Vec<adblock::resources::Resource> = serde_json::from_str(&json).unwrap();
        assert_eq!(read.len(), 2);
        assert_eq!(read[1].name, "hide.js");
        assert_eq!(read[1].permission.to_bits(), TRUSTED);
    }
}

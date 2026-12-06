//! From list texts to WebKit content rules and to the engine that picks scriptlets. Runs off the
//! main thread: nothing here touches GTK or WebKit.

use crate::i18n::tr;
use adblock::content_blocking::{CbAction, CbRule, CbTrigger, CbType};
use adblock::lists::{FilterSet, ParseOptions};
use adblock::resources::PermissionMask;
use adblock::Engine;
use std::collections::{BTreeSet, HashMap};

/// WebKit refuses a longer list (ContentExtensionParser.cpp).
const MAX_RULES: usize = 150_000;
/// Permission of the lists allowed to use trusted scriptlets.
pub const TRUSTED: u8 = 1;

pub struct Source {
    pub text: String,
    pub trusted: bool,
}

pub struct Compiled {
    /// Each one is a JSON rule list for WebKit.
    pub groups: Vec<String>,
    pub rules: usize,
    /// The serialized engine.
    pub engine: Vec<u8>,
}

fn options(source: &Source) -> ParseOptions {
    ParseOptions {
        permissions: PermissionMask::from_bits(if source.trusted { TRUSTED } else { 0 }),
        ..ParseOptions::default()
    }
}

/// Splits `rules` in lists of at most `max`, each ending with every exception: an exception only
/// works inside its own list.
fn split<T: Clone>(rules: Vec<T>, exceptions: &[T], max: usize) -> Vec<Vec<T>> {
    let room = max.saturating_sub(exceptions.len()).max(1);
    rules.chunks(room).map(|chunk| chunk.iter().chain(exceptions).cloned().collect()).collect()
}

/// `#@#`: "do not hide this here". `adblock` turns such a line into a rule that hides the selector
/// everywhere else, so these are converted apart and applied to the hiding rules instead.
fn is_cosmetic_exception(line: &str) -> bool {
    line.contains("#@#") || line.contains("#@?#") || line.contains("#@$#")
}

/// Selector → sites where it must not be hidden; `None` for nowhere at all.
type Unhide = HashMap<String, Option<BTreeSet<String>>>;

/// Reads the exceptions through the converter, which writes their selectors as it writes those of
/// the hiding rules and their sites as `unless-domain`.
fn unhide(sources: &[Source]) -> Result<Unhide, String> {
    let mut set = FilterSet::new(true);
    for source in sources {
        let lines: Vec<&str> = source.text.lines().filter(|l| is_cosmetic_exception(l)).collect();
        set.add_filter_list(lines.join("\n"), options(source));
    }
    let mut found = Unhide::new();
    for rule in convert(set)? {
        let (CbType::CssDisplayNone, Some(selector)) = (rule.action.typ, rule.action.selector) else { continue };
        match (rule.trigger.unless_domain, rule.trigger.if_domain) {
            (Some(sites), _) => {
                if let Some(known) = found.entry(selector).or_insert_with(|| Some(BTreeSet::new())) {
                    known.extend(sites);
                }
            }
            (None, None) => {
                found.insert(selector, None);
            }
            // Only negated sites: too rare to be worth a guess.
            (None, Some(_)) => {}
        }
    }
    // Without a site the parser rejects the line.
    for line in sources.iter().flat_map(|s| s.text.lines()) {
        if let Some(selector) = line.strip_prefix("#@#").filter(|s| !s.starts_with("+js")) {
            found.insert(selector.trim().to_string(), None);
        }
    }
    Ok(found)
}

fn within(host: &str, site: &str) -> bool {
    host == site || host.strip_suffix(site).is_some_and(|rest| rest.ends_with('.'))
}

/// A filter written for a site also covers its subdomains; WebKit needs a leading `*` for that.
fn with_subdomains(sites: Vec<String>) -> Vec<String> {
    sites.into_iter().map(|s| if s.starts_with('*') { s } else { format!("*{s}") }).collect()
}

/// A hiding rule with the exceptions applied and its sites covering subdomains; `None` if nothing
/// is left of it. When both cannot be said, the rule gives way: better an advert than a broken page.
fn restrict(mut rule: CbRule, unhide: &Unhide) -> Option<CbRule> {
    let excepted = match rule.action.selector.as_ref().and_then(|s| unhide.get(s)) {
        Some(None) => return None,
        Some(Some(sites)) => Some(sites),
        None => None,
    };
    if let Some(excepted) = excepted {
        match rule.trigger.if_domain.as_mut() {
            Some(sites) => {
                sites.retain(|site| !excepted.iter().any(|e| within(e, site) || within(site, e)));
                if sites.is_empty() {
                    return None;
                }
            }
            None => {
                let unless = rule.trigger.unless_domain.get_or_insert_default();
                unless.extend(excepted.iter().filter(|e| !unless.contains(e)).cloned().collect::<Vec<_>>());
            }
        }
    }
    rule.trigger.if_domain = rule.trigger.if_domain.map(with_subdomains);
    rule.trigger.unless_domain = rule.trigger.unless_domain.map(with_subdomains);
    Some(rule)
}

/// Sites that switch hiding off: (generic hiding, all hiding). `adblock` cannot express these.
fn hiding_off(sources: &[Source]) -> (BTreeSet<String>, BTreeSet<String>) {
    let (mut generic, mut all) = (BTreeSet::new(), BTreeSet::new());
    for line in sources.iter().flat_map(|s| s.text.lines()) {
        let Some((pattern, options)) = line.strip_prefix("@@||").and_then(|rest| rest.split_once('$')) else {
            continue;
        };
        let site = pattern.trim_end_matches(['^', '/', '|']).to_ascii_lowercase();
        let plain = site.contains('.')
            && !site.ends_with('.')
            && site.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-');
        if !plain {
            continue;
        }
        for option in options.split(',') {
            match option {
                "generichide" | "ghide" => generic.insert(site.clone()),
                "elemhide" | "ehide" => all.insert(site.clone()),
                _ => false,
            };
        }
    }
    (generic, all)
}

/// The rule that undoes the previous ones of its list on `sites`.
fn ignore_on(sites: BTreeSet<String>) -> Option<CbRule> {
    (!sites.is_empty()).then(|| CbRule {
        action: CbAction { typ: CbType::IgnorePreviousRules, selector: None },
        trigger: CbTrigger {
            url_filter: ".*".into(),
            if_domain: Some(with_subdomains(sites.into_iter().collect())),
            ..CbTrigger::default()
        },
    })
}

/// Network, generic hiding and per site hiding go in separate lists, split further if needed:
/// each kind has its own exceptions.
fn group(rules: Vec<CbRule>, sources: &[Source]) -> Result<(Vec<String>, usize), String> {
    let unhide = unhide(sources)?;
    let (mut network, mut generic, mut specific, mut exceptions) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for rule in rules {
        match rule.action.typ {
            CbType::IgnorePreviousRules => exceptions.push(rule),
            CbType::CssDisplayNone => {
                if let Some(rule) = restrict(rule, &unhide) {
                    let list = if rule.trigger.if_domain.is_some() { &mut specific } else { &mut generic };
                    list.push(rule);
                }
            }
            _ => network.push(rule),
        }
    }
    let count = network.len() + generic.len() + specific.len() + exceptions.len();
    let (mut generic_off, all_off) = hiding_off(sources);
    generic_off.extend(all_off.iter().cloned());
    let generic_off: Vec<CbRule> = ignore_on(generic_off).into_iter().collect();
    let all_off: Vec<CbRule> = ignore_on(all_off).into_iter().collect();
    let groups = split(network, &exceptions, MAX_RULES)
        .into_iter()
        .chain(split(generic, &generic_off, MAX_RULES))
        .chain(split(specific, &all_off, MAX_RULES))
        .map(|list| serde_json::to_string(&list).map_err(|e| e.to_string()))
        .collect::<Result<_, _>>()?;
    Ok((groups, count))
}

fn convert(set: FilterSet) -> Result<Vec<CbRule>, String> {
    set.into_content_blocking()
        .map(|(rules, _)| rules)
        .map_err(|()| tr("the lists could not be converted"))
}

pub fn compile(sources: &[Source]) -> Result<Compiled, String> {
    // The conversion needs a set that remembers the source of each filter.
    let mut set = FilterSet::new(true);
    for source in sources {
        let lines: Vec<&str> = source.text.lines().filter(|l| !is_cosmetic_exception(l)).collect();
        set.add_filter_list(lines.join("\n"), options(source));
    }
    let (groups, count) = group(convert(set)?, sources)?;

    let mut set = FilterSet::new(false);
    for source in sources {
        set.add_filter_list(source.text.clone(), options(source));
    }
    let engine = Engine::new_with_filter_set(set).serialize();
    Ok(Compiled { groups, rules: count, engine })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_chunk_carries_the_exceptions() {
        assert_eq!(split(vec![1, 2, 3, 4, 5], &[9], 3), [vec![1, 2, 9], vec![3, 4, 9], vec![5, 9]]);
        assert!(split(Vec::new(), &[9], 3).is_empty());
    }

    #[test]
    fn lists_become_webkit_rules() {
        let source = Source {
            text: "||ads.example^\n##.banner\nexample.org##.side\n@@||ads.example/ok.js\n".into(),
            trusted: false,
        };
        let compiled = compile(&[source]).unwrap();
        assert_eq!(compiled.groups.len(), 3);
        assert!(compiled.groups[0].contains("\"block\"") && compiled.groups[0].contains("ignore-previous-rules"));
        assert!(compiled.groups[1].contains("css-display-none"));
        assert!(!compiled.engine.is_empty());
    }

    #[test]
    fn exceptions_restrict_hiding_instead_of_adding_it() {
        let source = Source {
            text: "##.wide\nnews.example##.local\nshop.example#@#.wide\nother.example#@#.never\n\
                   news.example#@#.local\n##.gone\n#@#.gone\nsite.example##.kept\n\
                   @@||plain.example^$generichide\n"
                .into(),
            trusted: false,
        };
        let rules: Vec<Vec<CbRule>> =
            compile(&[source]).unwrap().groups.iter().map(|g| serde_json::from_str(g).unwrap()).collect();
        let selectors: Vec<&str> = rules.iter().flatten().filter_map(|r| r.action.selector.as_deref()).collect();
        // `.never` was only excepted, `.local` only existed where it is excepted, `.gone` everywhere.
        assert_eq!(selectors, [".wide", ".kept"]);
        let sites = |sites: &Option<Vec<String>>| sites.clone().unwrap_or_default();
        assert_eq!(sites(&rules[0][0].trigger.unless_domain), ["*shop.example"]);
        assert_eq!(sites(&rules[0][1].trigger.if_domain), ["*plain.example"]);
        assert_eq!(sites(&rules[1][0].trigger.if_domain), ["*site.example"]);
    }
}

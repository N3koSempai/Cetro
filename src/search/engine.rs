//! The engines the common search bar and the AI search can use. SearXNG goes through the rotation of public instances
//! (`SearchService`); the others are one fixed address and any check they ask for is left to the person.
//! The AI search has its own choice and falls back to SearXNG.

use crate::i18n::n_;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SearchEngine {
    #[default]
    SearXng,
    DuckDuckGo,
    Ecosia,
    /// Last on purpose: it is the one that tracks the most.
    Google,
}

impl SearchEngine {
    /// In the order they are offered.
    pub const ALL: [SearchEngine; 4] = [Self::SearXng, Self::DuckDuckGo, Self::Ecosia, Self::Google];

    /// What is stored in `settings.json`.
    pub fn id(self) -> &'static str {
        match self {
            Self::SearXng => "searxng",
            Self::DuckDuckGo => "duckduckgo",
            Self::Ecosia => "ecosia",
            Self::Google => "google",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|e| e.id() == id)
    }

    /// Brand names are not translated.
    pub fn name(self) -> &'static str {
        match self {
            Self::SearXng => "SearXNG",
            Self::DuckDuckGo => "DuckDuckGo",
            Self::Ecosia => "Ecosia",
            Self::Google => "Google",
        }
    }

    /// One line on what choosing it means; to be passed through `tr`.
    pub fn note(self) -> &'static str {
        match self {
            Self::SearXng => n_("Public instances, no tracking. Recommended."),
            Self::DuckDuckGo => n_("Private, but it may ask you to solve a check."),
            Self::Ecosia => n_("Plants trees with its income. It may ask for a check."),
            Self::Google => n_("The most complete results, but it tracks your searches."),
        }
    }

    /// The results page for `query`; `None` for SearXNG, whose address depends on the instance.
    pub fn url(self, query: &str) -> Option<String> {
        let q = crate::url::encode_query(query);
        match self {
            Self::SearXng => None,
            Self::DuckDuckGo => Some(format!("https://duckduckgo.com/?q={q}")),
            Self::Ecosia => Some(format!("https://www.ecosia.org/search?q={q}")),
            Self::Google => Some(format!("https://www.google.com/search?q={q}")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_round_trip_and_only_searxng_needs_an_instance() {
        for e in SearchEngine::ALL {
            assert_eq!(SearchEngine::from_id(e.id()), Some(e));
            assert_eq!(e.url("a b").is_some(), e != SearchEngine::SearXng);
        }
        assert_eq!(SearchEngine::from_id("bing"), None);
        assert_eq!(SearchEngine::Google.url("a b").unwrap(), "https://www.google.com/search?q=a%20b");
    }
}

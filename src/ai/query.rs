//! From the user's question to the web searches whose results will be the sources of the answer.
//! The model output is untrusted: only short, distinct lines are taken as searches.

use crate::search::web::fold;

pub const PROMPT: &str = include_str!("prompt_consulta.txt");
const MAX_QUERIES: usize = 2;
const MAX_WORDS: usize = 16;
const MAX_CHARS: usize = 150;

/// Removes the list marker, label, quotes and final punctuation a model may add to a line.
fn clean(line: &str) -> &str {
    let mut line = line.trim().trim_start_matches(['-', '*', '•', ' ']);
    // "1. " or "2) ", but not a query that starts with a number.
    if let Some((number, rest)) = line.split_once(['.', ')']) {
        if (1..=2).contains(&number.len()) && number.bytes().all(|b| b.is_ascii_digit()) && rest.starts_with(' ') {
            line = rest.trim();
        }
    }
    if let Some((label, rest)) = line.split_once(": ") {
        if ["búsqueda", "busqueda", "consulta", "query", "search"]
            .iter()
            .any(|word| label.to_lowercase().starts_with(word))
        {
            line = rest;
        }
    }
    line.trim_matches(|c: char| c.is_whitespace() || "\"'«»“”`*.,;".contains(c))
}

/// The searches in the model reply, at most [`MAX_QUERIES`]; empty if none is usable.
pub fn from_model(reply: &str) -> Vec<String> {
    let mut queries: Vec<String> = Vec::new();
    for line in reply.lines().map(clean) {
        // A line ending in ':' introduces the list; a long one is an explanation or an answer;
        // an address is not a search.
        if line.is_empty()
            || line.ends_with(':')
            || line.contains("://")
            || line.starts_with("www.")
            || line.split_whitespace().count() > MAX_WORDS
            || line.chars().count() > MAX_CHARS
            || queries.iter().any(|q| fold(q) == fold(line))
        {
            continue;
        }
        queries.push(line.to_string());
        if queries.len() == MAX_QUERIES {
            break;
        }
    }
    queries
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_up_to_two_searches() {
        let reply = "Aquí tienes las búsquedas:\n\n1. \"motor diésel averías\"\n- consumo diésel gasolina.\nBúsqueda: precio gasolina\ncuarta";
        assert_eq!(from_model(reply), ["motor diésel averías", "consumo diésel gasolina"]);
    }

    #[test]
    fn drops_repeated_and_overlong_lines() {
        assert_eq!(from_model("Mazda 3\nmazda 3\n2025 mejores móviles"), ["Mazda 3", "2025 mejores móviles"]);
        assert_eq!(from_model("Búsqueda: precio gasolina"), ["precio gasolina"]);
        assert!(from_model(&"palabra ".repeat(20)).is_empty());
        assert!(from_model("").is_empty());
        assert!(from_model("https://example.org/a\n- www.example.org").is_empty());
    }
}

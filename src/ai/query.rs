//! De la pregunta del usuario a lo que se escribe en el buscador ("modo indio").
//! La salida del modelo se valida; si no parece una búsqueda sobre la pregunta, se descarta.

use crate::search::web::fold;

pub const PROMPT: &str = include_str!("prompt_consulta.txt");
const MAX_WORDS: usize = 8;
const MAX_CHARS: usize = 100;

fn words(text: &str) -> impl Iterator<Item = &str> {
    text.split_whitespace()
        .map(|w| w.trim_matches(|c: char| "¿?¡!.,;:\"'«»“”()[]*`".contains(c)))
        .filter(|w| !w.is_empty())
}

/// Limpia la respuesta del modelo. `None` si no parece una búsqueda sobre la pregunta.
pub fn from_model(reply: &str, question: &str) -> Option<String> {
    let mut line = reply.lines().map(str::trim).find(|l| !l.is_empty())?;
    for label in ["Búsqueda:", "búsqueda:", "Busqueda:", "Consulta:", "- "] {
        line = line.strip_prefix(label).unwrap_or(line).trim();
    }
    let query: Vec<&str> = words(line).collect();
    let text = query.join(" ");
    if query.is_empty() || query.len() > MAX_WORDS || text.chars().count() > MAX_CHARS {
        return None;
    }
    // Si menos de la mitad de sus palabras vienen de la pregunta, el modelo se ha ido a otra cosa
    // (la respondió o copió un ejemplo).
    let asked: Vec<String> = words(question).map(fold).collect();
    let shared = query.iter().filter(|w| asked.contains(&fold(w))).count();
    (shared * 2 >= query.len()).then_some(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limpia_la_respuesta_del_modelo() {
        let q = "¿Quién fue Albert Einstein?";
        assert_eq!(from_model("\n Búsqueda: \"Albert Einstein\".\n", q).as_deref(), Some("Albert Einstein"));
    }

    #[test]
    fn rechaza_respuestas_que_no_son_la_busqueda() {
        let q = "quien fue albert einstein";
        assert_eq!(from_model("", q), None);
        assert_eq!(from_model("pintor mona lisa", q), None);
        assert_eq!(from_model("receta pan albert", q), None);
        assert_eq!(from_model("Albert Einstein fue un físico alemán que desarrolló la teoría de la relatividad", q), None);
    }
}

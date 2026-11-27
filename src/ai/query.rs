//! De la pregunta del usuario a lo que se escribe en el buscador ("modo indio").
//! La salida del modelo se valida; si no sirve, se recortan las palabras de relleno sin IA.

use crate::search::web::fold;

pub const PROMPT: &str = include_str!("prompt_consulta.txt");
const MAX_WORDS: usize = 8;
const MAX_CHARS: usize = 100;

/// Relleno que quita el respaldo sin IA (sin tildes). "más", "no" y "sin" cambian el significado.
const STOPWORDS: &[&str] = &[
    "a", "al", "algo", "como", "con", "cual", "cuales", "cuando", "cuanto", "cuanta", "cuantos",
    "cuantas", "de", "del", "dime", "donde", "el", "en", "era", "eran", "es", "esta", "estan",
    "explicame", "favor", "fue", "fueron", "hay", "hola", "la", "las", "le", "lo", "los", "me",
    "o", "oye", "para", "por", "puedo", "que", "quien", "quienes", "quiero", "saber", "se", "ser",
    "sobre", "son", "su", "sus", "un", "una", "unas", "unos", "y",
];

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
    // Sin ninguna palabra en común, el modelo se ha ido a otra cosa (p. ej. copió un ejemplo).
    let asked: Vec<String> = words(question).map(fold).collect();
    query
        .iter()
        .map(|w| fold(w))
        .any(|w| !STOPWORDS.contains(&w.as_str()) && asked.contains(&w))
        .then_some(text)
}

/// Respaldo sin IA: la pregunta sin palabras de relleno (o entera si no queda nada).
pub fn without_filler(question: &str) -> String {
    let kept: Vec<&str> = words(question)
        .filter(|w| !STOPWORDS.contains(&fold(w).as_str()))
        .collect();
    if kept.is_empty() {
        question.trim().to_string()
    } else {
        kept.join(" ")
    }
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
        assert_eq!(from_model("Albert Einstein fue un físico alemán que desarrolló la teoría de la relatividad", q), None);
    }

    #[test]
    fn respaldo_quita_el_relleno_y_conserva_lo_importante() {
        assert_eq!(without_filler("quien fue albert einstein"), "albert einstein");
        assert_eq!(
            without_filler("¿Cuáles son los motores de auto más eficientes?"),
            "motores auto más eficientes"
        );
        assert_eq!(without_filler("qué es"), "qué es");
    }
}

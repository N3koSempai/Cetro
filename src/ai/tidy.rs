//! Repairs what a small model often gets wrong in the answer: citations placed before their
//! sentence and sentences said twice. Anything else is left as it came.

use crate::search::web::fold;

/// Share of the words of a sentence already in an earlier one for it to count as a repetition.
const REPEATED: f32 = 0.85;
/// Shorter sentences are never dropped.
const MIN_WORDS: usize = 5;

/// Length of the `[n]` or `[n, m]` at the start of `s`.
fn citation(s: &str) -> Option<usize> {
    let close = s.strip_prefix('[')?.find(']')?;
    let inside = &s[1..close + 1];
    (inside.chars().any(|c| c.is_ascii_digit()) && inside.chars().all(|c| c.is_ascii_digit() || c == ',' || c == ' '))
        .then_some(close + 2)
}

/// Splits the citations at the start of `s` from the rest.
fn leading_citations(s: &str) -> (&str, &str) {
    let mut end = 0;
    while let Some(len) = citation(s[end..].trim_start()) {
        end = s.len() - s[end..].trim_start().len() + len;
    }
    (&s[..end], s[end..].trim_start())
}

/// Splits at '.', '!' or '?' followed by a space and what `starts` accepts.
fn split(line: &str, starts: impl Fn(&str) -> bool) -> Vec<&str> {
    let mut out = Vec::new();
    let mut from = 0;
    for (i, c) in line.char_indices() {
        if matches!(c, '.' | '!' | '?') && line[i + 1..].starts_with(' ') && starts(line[i + 1..].trim_start()) {
            out.push(line[from..=i].trim());
            from = i + 1;
        }
    }
    out.push(line[from..].trim());
    out.retain(|s| !s.is_empty());
    out
}

/// "[1] Text." becomes "Text [1].", only in lines that open with a citation: elsewhere a citation
/// after a period belongs to the sentence before it.
fn move_citations(line: &str) -> String {
    if citation(line).is_none() {
        return line.to_string();
    }
    split(line, |next| citation(next).is_some())
        .into_iter()
        .map(|sentence| {
            let (cited, text) = leading_citations(sentence);
            if cited.is_empty() || text.is_empty() {
                return sentence.to_string();
            }
            let body = text.trim_end_matches(['.', '!', '?']);
            format!("{body} {cited}{}", &text[body.len()..])
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn words(sentence: &str) -> Vec<String> {
    fold(sentence)
        .split(|c: char| !c.is_alphanumeric())
        // Numbers always count: a new figure is new information.
        .filter(|w| w.chars().count() > 3 || w.chars().all(|c| c.is_ascii_digit()))
        .filter(|w| !w.is_empty())
        .map(str::to_string)
        .collect()
}

pub fn tidy(answer: &str) -> String {
    let mut seen: Vec<Vec<String>> = Vec::new();
    let mut lines = Vec::new();
    for line in answer.lines().map(str::trim) {
        let (marker, content) = match line.strip_prefix("- ").or_else(|| line.strip_prefix("* ")) {
            Some(content) => ("- ", content),
            None => ("", line),
        };
        let content = move_citations(content);
        let kept: Vec<&str> = split(&content, |next| next.starts_with(|c: char| c.is_uppercase() || "¿¡*".contains(c)))
            .into_iter()
            .filter(|sentence| {
                // Citation numbers are not part of what the sentence says.
                let said: String = sentence
                    .split(['[', ']'])
                    .step_by(2)
                    .collect::<Vec<_>>()
                    .join(" ");
                let said = words(&said);
                if said.len() < MIN_WORDS {
                    return true;
                }
                let repeated = seen.iter().any(|earlier| {
                    let shared = said.iter().filter(|w| earlier.contains(w)).count();
                    let new_figure = said.iter().any(|w| w.chars().all(|c| c.is_ascii_digit()) && !earlier.contains(w));
                    !new_figure && shared as f32 >= REPEATED * said.len() as f32
                });
                if !repeated {
                    seen.push(said);
                }
                !repeated
            })
            .collect();
        if !kept.is_empty() {
            lines.push(format!("{marker}{}", kept.join(" ")));
        } else if line.is_empty() {
            lines.push(String::new());
        }
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn citations_move_to_the_end_of_their_sentence() {
        assert_eq!(
            tidy("[1] Einstein was born in Ulm. [2][3] He moved to Bern."),
            "Einstein was born in Ulm [1]. He moved to Bern [2][3]."
        );
        // Already at the end: untouched.
        let right = "Nació en Ulm. [1] Se mudó a Berna [2].";
        assert_eq!(tidy(right), right);
    }

    #[test]
    fn repeated_sentences_are_dropped() {
        let text = "Einstein desarrolló la teoría de la relatividad general [1].\n\n\
                    - La teoría de la relatividad general la desarrolló Einstein [2].\n\
                    La teoría de la relatividad general la desarrolló Einstein en 1915 [2].";
        assert_eq!(
            tidy(text),
            "Einstein desarrolló la teoría de la relatividad general [1].\n\n\
             La teoría de la relatividad general la desarrolló Einstein en 1915 [2]."
        );
    }
}

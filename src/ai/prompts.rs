//! Prompts of the AI search. A language without its own set uses the English one; either way
//! the model is told to answer in the language of the question.

pub struct Prompts {
    pub query: &'static str,
    pub answer: &'static str,
    /// Words that frame the data in the user message.
    pub question: &'static str,
    pub source: &'static str,
}

const EN: Prompts = Prompts {
    query: include_str!("prompts/en/query.txt"),
    answer: include_str!("prompts/en/answer.txt"),
    question: "Question",
    source: "source",
};

const ES: Prompts = Prompts {
    query: include_str!("prompts/es/query.txt"),
    answer: include_str!("prompts/es/answer.txt"),
    question: "Pregunta",
    source: "fuente",
};

pub fn current() -> &'static Prompts {
    match crate::i18n::ui_language().as_str() {
        "es" => &ES,
        _ => &EN,
    }
}

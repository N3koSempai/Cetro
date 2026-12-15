//! Prompts of the AI search. A language without its own set uses the English one; either way
//! the model is told to answer in the language of the question.

pub struct Prompts {
    pub query: &'static str,
    pub answer: &'static str,
    /// Words that frame the data in the user message.
    pub question: &'static str,
    pub source: &'static str,
    /// Notes on one part of a video, and the summary of the whole.
    pub video_notes: &'static str,
    pub video_summary: &'static str,
    /// Words that frame the data of a video summary.
    pub language: &'static str,
    pub title: &'static str,
}

const EN: Prompts = Prompts {
    query: include_str!("prompts/en/query.txt"),
    answer: include_str!("prompts/en/answer.txt"),
    question: "Question",
    source: "source",
    video_notes: include_str!("prompts/en/video_notes.txt"),
    video_summary: include_str!("prompts/en/video_summary.txt"),
    language: "Language",
    title: "Title",
};

const ES: Prompts = Prompts {
    query: include_str!("prompts/es/query.txt"),
    answer: include_str!("prompts/es/answer.txt"),
    question: "Pregunta",
    source: "fuente",
    video_notes: include_str!("prompts/es/video_notes.txt"),
    video_summary: include_str!("prompts/es/video_summary.txt"),
    language: "Idioma",
    title: "Título",
};

pub fn current() -> &'static Prompts {
    match crate::i18n::ui_language().as_str() {
        "es" => &ES,
        _ => &EN,
    }
}

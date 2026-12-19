//! The voices and accents offered for voice chats (plan.md 4.5): Gemini's
//! prebuilt voices, and English accents. An accent is a language code plus
//! a line in the system prompt, because the native-audio models follow the
//! prompt more closely than the code.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Female,
    Male,
}

pub struct Voice {
    pub name: &'static str,
    /// Google's one-word description of how it sounds.
    pub style: &'static str,
    pub kind: Kind,
}

const fn v(name: &'static str, style: &'static str, kind: Kind) -> Voice {
    Voice { name, style, kind }
}

/// Gemini Live's prebuilt voices.
pub const VOICES: &[Voice] = &[
    v("Aoede", "Breezy", Kind::Female),
    v("Kore", "Firm", Kind::Female),
    v("Leda", "Youthful", Kind::Female),
    v("Zephyr", "Bright", Kind::Female),
    v("Autonoe", "Bright", Kind::Female),
    v("Callirrhoe", "Easy-going", Kind::Female),
    v("Despina", "Smooth", Kind::Female),
    v("Erinome", "Clear", Kind::Female),
    v("Laomedeia", "Upbeat", Kind::Female),
    v("Achernar", "Soft", Kind::Female),
    v("Gacrux", "Mature", Kind::Female),
    v("Pulcherrima", "Forward", Kind::Female),
    v("Vindemiatrix", "Gentle", Kind::Female),
    v("Sulafat", "Warm", Kind::Female),
    v("Puck", "Upbeat", Kind::Male),
    v("Charon", "Informative", Kind::Male),
    v("Fenrir", "Excitable", Kind::Male),
    v("Orus", "Firm", Kind::Male),
    v("Enceladus", "Breathy", Kind::Male),
    v("Iapetus", "Clear", Kind::Male),
    v("Umbriel", "Easy-going", Kind::Male),
    v("Algieba", "Smooth", Kind::Male),
    v("Algenib", "Gravelly", Kind::Male),
    v("Rasalgethi", "Informative", Kind::Male),
    v("Alnilam", "Firm", Kind::Male),
    v("Schedar", "Even", Kind::Male),
    v("Achird", "Friendly", Kind::Male),
    v("Zubenelgenubi", "Casual", Kind::Male),
    v("Sadachbia", "Lively", Kind::Male),
    v("Sadaltager", "Knowledgeable", Kind::Male),
];

pub struct Accent {
    /// The config value.
    pub id: &'static str,
    pub label: &'static str,
    pub language: &'static str,
    /// Added to the voice prompt.
    pub instruction: &'static str,
}

pub const ACCENTS: &[Accent] = &[
    Accent { id: "american", label: "American", language: "en-US", instruction: "Speak English with a natural American accent." },
    Accent { id: "british", label: "British", language: "en-GB", instruction: "Speak English with a natural British (southern English) accent." },
    Accent { id: "indian", label: "Indian", language: "en-IN", instruction: "Speak English with a natural Indian English accent." },
    Accent { id: "australian", label: "Australian", language: "en-AU", instruction: "Speak English with a natural Australian accent." },
];

/// The accent for a config value (American if unknown).
pub fn accent(id: &str) -> &'static Accent {
    ACCENTS.iter().find(|a| a.id.eq_ignore_ascii_case(id)).unwrap_or(&ACCENTS[0])
}

/// The line a voice says as a sample.
pub fn sample_line(voice: &str, accent: &Accent) -> String {
    format!(
        "Say exactly this, and nothing else: \"Hi, I'm {voice}. This is how I'll sound when we talk.\" \
         {}",
        accent.instruction
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn voices_are_unique_and_default_is_listed() {
        let mut names: Vec<&str> = VOICES.iter().map(|v| v.name).collect();
        assert!(names.contains(&crate::config::GeminiConfig::default().voice.as_str()));
        names.sort();
        names.dedup();
        assert_eq!(names.len(), VOICES.len());
    }

    #[test]
    fn unknown_accent_falls_back_to_american() {
        assert_eq!(accent("British").language, "en-GB");
        assert_eq!(accent("martian").id, "american");
    }
}

//! The model's languages (whisper.cpp's list, in its order) with their
//! names in their own language: the Language picker shows them, and the
//! page's caption track is labelled with them (docs/local-transcripts.md).

/// Whisper's code, the BCP 47 tag the page and the record get, and the
/// language's own name.
pub const LANGUAGES: &[(&str, &str, &str)] = &[
    ("en", "en", "English"),
    ("zh", "zh", "中文"),
    ("de", "de", "Deutsch"),
    ("es", "es", "Español"),
    ("ru", "ru", "Русский"),
    ("ko", "ko", "한국어"),
    ("fr", "fr", "Français"),
    ("ja", "ja", "日本語"),
    ("pt", "pt", "Português"),
    ("tr", "tr", "Türkçe"),
    ("pl", "pl", "Polski"),
    ("ca", "ca", "Català"),
    ("nl", "nl", "Nederlands"),
    ("ar", "ar", "العربية"),
    ("sv", "sv", "Svenska"),
    ("it", "it", "Italiano"),
    ("id", "id", "Bahasa Indonesia"),
    ("hi", "hi", "हिन्दी"),
    ("fi", "fi", "Suomi"),
    ("vi", "vi", "Tiếng Việt"),
    ("he", "he", "עברית"),
    ("uk", "uk", "Українська"),
    ("el", "el", "Ελληνικά"),
    ("ms", "ms", "Bahasa Melayu"),
    ("cs", "cs", "Čeština"),
    ("ro", "ro", "Română"),
    ("da", "da", "Dansk"),
    ("hu", "hu", "Magyar"),
    ("ta", "ta", "தமிழ்"),
    ("no", "no", "Norsk"),
    ("th", "th", "ไทย"),
    ("ur", "ur", "اردو"),
    ("hr", "hr", "Hrvatski"),
    ("bg", "bg", "Български"),
    ("lt", "lt", "Lietuvių"),
    ("la", "la", "Latina"),
    ("mi", "mi", "Māori"),
    ("ml", "ml", "മലയാളം"),
    ("cy", "cy", "Cymraeg"),
    ("sk", "sk", "Slovenčina"),
    ("te", "te", "తెలుగు"),
    ("fa", "fa", "فارسی"),
    ("lv", "lv", "Latviešu"),
    ("bn", "bn", "বাংলা"),
    ("sr", "sr", "Српски"),
    ("az", "az", "Azərbaycan"),
    ("sl", "sl", "Slovenščina"),
    ("kn", "kn", "ಕನ್ನಡ"),
    ("et", "et", "Eesti"),
    ("mk", "mk", "Македонски"),
    ("br", "br", "Brezhoneg"),
    ("eu", "eu", "Euskara"),
    ("is", "is", "Íslenska"),
    ("hy", "hy", "Հայերեն"),
    ("ne", "ne", "नेपाली"),
    ("mn", "mn", "Монгол"),
    ("bs", "bs", "Bosanski"),
    ("kk", "kk", "Қазақ"),
    ("sq", "sq", "Shqip"),
    ("sw", "sw", "Kiswahili"),
    ("gl", "gl", "Galego"),
    ("mr", "mr", "मराठी"),
    ("pa", "pa", "ਪੰਜਾਬੀ"),
    ("si", "si", "සිංහල"),
    ("km", "km", "ខ្មែរ"),
    ("sn", "sn", "ChiShona"),
    ("yo", "yo", "Yorùbá"),
    ("so", "so", "Soomaali"),
    ("af", "af", "Afrikaans"),
    ("oc", "oc", "Occitan"),
    ("ka", "ka", "ქართული"),
    ("be", "be", "Беларуская"),
    ("tg", "tg", "Тоҷикӣ"),
    ("sd", "sd", "سنڌي"),
    ("gu", "gu", "ગુજરાતી"),
    ("am", "am", "አማርኛ"),
    ("yi", "yi", "ייִדיש"),
    ("lo", "lo", "ລາວ"),
    ("uz", "uz", "Oʻzbek"),
    ("fo", "fo", "Føroyskt"),
    ("ht", "ht", "Kreyòl ayisyen"),
    ("ps", "ps", "پښتو"),
    ("tk", "tk", "Türkmen"),
    ("nn", "nn", "Nynorsk"),
    ("mt", "mt", "Malti"),
    ("sa", "sa", "संस्कृतम्"),
    ("lb", "lb", "Lëtzebuergesch"),
    ("my", "my", "မြန်မာ"),
    ("bo", "bo", "བོད་སྐད"),
    ("tl", "tl", "Tagalog"),
    ("mg", "mg", "Malagasy"),
    ("as", "as", "অসমীয়া"),
    ("tt", "tt", "Татар"),
    ("haw", "haw", "ʻŌlelo Hawaiʻi"),
    ("ln", "ln", "Lingála"),
    ("ha", "ha", "Hausa"),
    ("ba", "ba", "Башҡорт"),
    ("jw", "jv", "Basa Jawa"),
    ("su", "su", "Basa Sunda"),
    ("yue", "yue", "粵語"),
];

/// A whisper code the picker offers.
pub fn is_supported(code: &str) -> bool {
    LANGUAGES.iter().any(|(whisper, _, _)| *whisper == code)
}

/// The BCP 47 tag of a whisper code (`jw` is `jv`).
pub fn tag(code: &str) -> String {
    LANGUAGES.iter().find(|(whisper, _, _)| *whisper == code).map_or_else(|| code.to_string(), |(_, tag, _)| tag.to_string())
}

/// The language's own name for a tag or whisper code, else the tag.
pub fn label(code: &str) -> String {
    let base = code.split(['-', '_']).next().unwrap_or(code);
    LANGUAGES.iter().find(|(whisper, tag, _)| *whisper == base || *tag == base).map_or_else(|| code.to_string(), |(_, _, name)| name.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tags_and_labels() {
        assert_eq!(LANGUAGES.len(), 100);
        assert!(is_supported("tr") && !is_supported("xx") && !is_supported(""));
        assert_eq!(tag("jw"), "jv");
        assert_eq!(label("jv"), "Basa Jawa");
        assert_eq!(label("tr"), "Türkçe");
        assert_eq!(label("pt-BR"), "Português");
        assert_eq!(label("xx"), "xx");
    }
}

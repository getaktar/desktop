//! A destination's page look (docs/share-pages.md, "Page look per
//! destination"): the `theme` every page written for it carries, and
//! whether the "Shared with Aktar" line shows.

use serde::{Deserialize, Serialize};

/// The presets the page knows; anything else is the default look.
pub const PRESETS: [&str; 6] = ["light", "dark", "paper", "mono", "night", "ocean"];
/// The page cuts the name and footer at these lengths; so does the app.
pub const MAX_NAME_CHARS: usize = 80;
pub const MAX_FOOTER_CHARS: usize = 200;

/// The destination's `pageTheme`, every field optional. Each field is read
/// on its own, so one this version can't read is left out rather than the
/// whole look.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PageTheme {
    #[serde(default, deserialize_with = "lenient", skip_serializing_if = "Option::is_none")]
    pub preset: Option<String>,
    /// `#rrggbb`.
    #[serde(default, deserialize_with = "lenient", skip_serializing_if = "Option::is_none")]
    pub accent: Option<String>,
    #[serde(default, deserialize_with = "lenient", skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// An http or https image shown at the top.
    #[serde(default, deserialize_with = "lenient", skip_serializing_if = "Option::is_none")]
    pub logo: Option<String>,
    #[serde(default, deserialize_with = "lenient", skip_serializing_if = "Option::is_none")]
    pub footer: Option<String>,
    /// An http or https image for the browser tab.
    #[serde(default, deserialize_with = "lenient", skip_serializing_if = "Option::is_none")]
    pub favicon: Option<String>,
    /// Hide "Shared with Aktar" (`brand: false` in the page data).
    #[serde(default, deserialize_with = "lenient", skip_serializing_if = "Option::is_none")]
    pub hide_brand: Option<bool>,
}

fn lenient<'de, D: serde::Deserializer<'de>, T: serde::de::DeserializeOwned>(deserializer: D) -> Result<Option<T>, D::Error> {
    let value = Option::<serde_json::Value>::deserialize(deserializer)?;
    Ok(value.and_then(|value| serde_json::from_value(value).ok()))
}

/// What goes in a page's data as `theme`: the look without `hideBrand`,
/// empty fields left out.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Theme {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub preset: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub accent: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub logo: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub footer: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub favicon: Option<String>,
}

/// `#rrggbb`, nothing else (the page ignores other colours).
pub fn is_accent(value: &str) -> bool {
    value.len() == 7 && value.starts_with('#') && value[1..].bytes().all(|byte| byte.is_ascii_hexdigit())
}

/// An absolute http or https URL with a host.
pub fn is_web_url(value: &str) -> bool {
    url::Url::parse(value).is_ok_and(|url| matches!(url.scheme(), "http" | "https") && url.host_str().is_some_and(|host| !host.is_empty()))
}

fn cleaned(value: Option<String>) -> Option<String> {
    value.map(|value| value.trim().to_string()).filter(|value| !value.is_empty())
}

impl PageTheme {
    /// Read from a transfer payload's `pageTheme` (lenient), cleaned.
    pub fn from_value(value: &serde_json::Value) -> Option<Self> {
        serde_json::from_value::<PageTheme>(value.clone()).ok().and_then(PageTheme::sanitized)
    }

    /// Trimmed, with what the page couldn't use dropped (an unknown preset,
    /// a colour that isn't `#rrggbb`, a URL that isn't http or https), the
    /// name and footer cut to the page's lengths, and `hideBrand` only when
    /// it's true. None when nothing is left.
    pub fn sanitized(self) -> Option<Self> {
        let theme = PageTheme {
            preset: cleaned(self.preset).map(|preset| preset.to_ascii_lowercase()).filter(|preset| PRESETS.contains(&preset.as_str())),
            accent: cleaned(self.accent).filter(|accent| is_accent(accent)).map(|accent| accent.to_ascii_lowercase()),
            name: cleaned(self.name).map(|name| name.chars().take(MAX_NAME_CHARS).collect::<String>().trim_end().to_string()),
            logo: cleaned(self.logo).filter(|url| is_web_url(url)),
            footer: cleaned(self.footer).map(|footer| footer.chars().take(MAX_FOOTER_CHARS).collect::<String>().trim_end().to_string()),
            favicon: cleaned(self.favicon).filter(|url| is_web_url(url)),
            hide_brand: (self.hide_brand == Some(true)).then_some(true),
        };
        (theme != PageTheme::default()).then_some(theme)
    }

    /// The page data's `theme`; None when only `hideBrand` (or nothing) is set.
    pub fn data(&self) -> Option<Theme> {
        let theme = Theme {
            preset: self.preset.clone(),
            accent: self.accent.clone(),
            name: self.name.clone(),
            logo: self.logo.clone(),
            footer: self.footer.clone(),
            favicon: self.favicon.clone(),
        };
        (theme != Theme::default()).then_some(theme)
    }

    pub fn hides_brand(&self) -> bool {
        self.hide_brand == Some(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_each_field_leniently() {
        let theme: PageTheme = serde_json::from_str(r##"{"preset":"paper","accent":5,"name":"Mivo","logo":["x"],"hideBrand":"yes","future":1}"##).unwrap();
        assert_eq!(theme, PageTheme { preset: Some("paper".into()), name: Some("Mivo".into()), ..PageTheme::default() });
        let none: PageTheme = serde_json::from_str("{}").unwrap();
        assert_eq!(none.sanitized(), None);
    }

    #[test]
    fn cleans_what_the_page_cannot_use() {
        let theme = PageTheme {
            preset: Some(" Ocean ".into()),
            accent: Some("#1F6FEB".into()),
            name: Some(format!("  {}  ", "n".repeat(100))),
            logo: Some("javascript:alert(1)".into()),
            footer: Some("f".repeat(300)),
            favicon: Some(" https://cdn.example.com/icon.png ".into()),
            hide_brand: Some(false),
        }
        .sanitized()
        .unwrap();
        assert_eq!(theme.preset.as_deref(), Some("ocean"));
        assert_eq!(theme.accent.as_deref(), Some("#1f6feb"));
        assert_eq!(theme.name.as_ref().unwrap().chars().count(), MAX_NAME_CHARS);
        assert_eq!(theme.logo, None);
        assert_eq!(theme.footer.as_ref().unwrap().chars().count(), MAX_FOOTER_CHARS);
        assert_eq!(theme.favicon.as_deref(), Some("https://cdn.example.com/icon.png"));
        assert_eq!(theme.hide_brand, None);
        let unknown = PageTheme { preset: Some("neon".into()), accent: Some("red".into()), ..PageTheme::default() };
        assert_eq!(unknown.sanitized(), None);
    }

    #[test]
    fn checks_colours_and_urls() {
        assert!(is_accent("#a1b2c3"));
        for bad in ["a1b2c3", "#abc", "#a1b2cg", "#a1b2c3 ", ""] {
            assert!(!is_accent(bad), "{bad}");
        }
        assert!(is_web_url("https://example.com/logo.png"));
        assert!(is_web_url("http://example.com"));
        for bad in ["ftp://example.com/a.png", "data:image/png;base64,AA", "/logo.png", "https://", "example.com/logo.png"] {
            assert!(!is_web_url(bad), "{bad}");
        }
    }

    #[test]
    fn writes_the_page_data_without_hide_brand() {
        let theme = PageTheme { preset: Some("dark".into()), footer: Some("Mivo Studio".into()), hide_brand: Some(true), ..PageTheme::default() };
        assert_eq!(serde_json::to_string(&theme.data().unwrap()).unwrap(), r#"{"preset":"dark","footer":"Mivo Studio"}"#);
        assert!(theme.hides_brand());
        let only_brand = PageTheme { hide_brand: Some(true), ..PageTheme::default() };
        assert_eq!(only_brand.data(), None);
        assert_eq!(serde_json::to_string(&only_brand).unwrap(), r#"{"hideBrand":true}"#);
    }
}

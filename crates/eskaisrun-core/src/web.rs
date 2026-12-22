//! What a query means for a web browser.

/// A page that Root Search can open.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebPage {
    pub title: String,
    pub url: String,
}

/// Where the words that are not an address are searched.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SearchEngine {
    #[default]
    Google,
    DuckDuckGo,
    Bing,
    Brave,
}

impl SearchEngine {
    pub const ALL: [Self; 4] = [Self::Google, Self::DuckDuckGo, Self::Bing, Self::Brave];

    /// Its name, which also identifies it in the stored settings.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Google => "Google",
            Self::DuckDuckGo => "DuckDuckGo",
            Self::Bing => "Bing",
            Self::Brave => "Brave",
        }
    }

    #[must_use]
    pub fn named(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|engine| engine.name() == name)
    }

    const fn address(self) -> &'static str {
        match self {
            Self::Google => "https://www.google.com/search?q=",
            Self::DuckDuckGo => "https://duckduckgo.com/?q=",
            Self::Bing => "https://www.bing.com/search?q=",
            Self::Brave => "https://search.brave.com/search?q=",
        }
    }
}

/// Endings that make a word an address. Many others are also file extensions or plain words.
const DOMAINS: [&str; 24] = [
    "ai", "app", "blog", "cat", "cloud", "co", "com", "de", "dev", "edu", "es", "eu", "fr", "gg",
    "gov", "info", "io", "it", "me", "net", "org", "tv", "uk", "us",
];

/// The pages for a query: itself when it is an address, and always a search for it.
#[must_use]
pub fn web_pages(query: &str, engine: SearchEngine) -> Vec<WebPage> {
    let query = query.trim();
    if query.is_empty() {
        return Vec::new();
    }
    let mut pages = Vec::new();
    if let Some(url) = address(query) {
        pages.push(WebPage { title: format!("Open {query}"), url });
    }
    pages.push(WebPage {
        title: format!("Search {} for “{query}”", engine.name()),
        url: format!("{}{}", engine.address(), encoded(query)),
    });
    pages
}

fn address(query: &str) -> Option<String> {
    if query.contains(|c: char| c.is_whitespace() || c.is_control() || matches!(c, '"' | '\\')) {
        return None;
    }
    let lower = query.to_ascii_lowercase();
    if ["https://", "http://"].iter().any(|scheme| {
        lower.strip_prefix(scheme).is_some_and(|rest| rest.starts_with(char::is_alphanumeric))
    }) {
        return Some(query.to_owned());
    }
    let host = lower.split(['/', '?', '#']).next().unwrap_or_default();
    let (name, port) = host.split_once(':').unwrap_or((host, "0"));
    if port.parse::<u16>().is_err() {
        return None;
    }
    // Servers on this computer rarely have a certificate.
    if name == "localhost" {
        return Some(format!("http://{query}"));
    }
    let (rest, domain) = name.rsplit_once('.')?;
    let valid =
        |label: &str| !label.is_empty() && label.chars().all(|c| c.is_alphanumeric() || c == '-');
    (DOMAINS.contains(&domain) && rest.split('.').all(valid)).then(|| format!("https://{query}"))
}

/// Percent-encode everything but the characters that are safe in any part of an address.
fn encoded(text: &str) -> String {
    use std::fmt::Write as _;

    let mut encoded = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            encoded.push(char::from(byte));
        } else {
            let _ = write!(encoded, "%{byte:02X}");
        }
    }
    encoded
}

#[cfg(test)]
mod tests {
    use super::*;

    fn opened(query: &str) -> Option<String> {
        let mut pages = web_pages(query, SearchEngine::Google);
        (pages.len() == 2).then(|| pages.swap_remove(0).url)
    }

    #[test]
    fn addresses_open_and_keep_what_was_typed() {
        for (query, url) in [
            ("github.com", "https://github.com"),
            (" docs.rs.dev/A?b=C#d ", "https://docs.rs.dev/A?b=C#d"),
            ("http://example.org", "http://example.org"),
            ("localhost:3000/admin", "http://localhost:3000/admin"),
            ("españa.es", "https://españa.es"),
        ] {
            assert_eq!(opened(query).as_deref(), Some(url));
        }
    }

    #[test]
    fn other_words_are_only_searched() {
        for query in [
            "main.rs",
            "notes.txt",
            "com",
            ".com",
            "a..com",
            "what is example.com",
            "javascript:alert(1)",
            "file:///C:/a.exe",
            "https://",
            "example.com:port",
            "user@example.com",
            r"example.com\a",
        ] {
            assert_eq!(opened(query), None, "{query}");
            assert_eq!(web_pages(query, SearchEngine::Google).len(), 1, "{query}");
        }
        assert_eq!(web_pages("  ", SearchEngine::Google), Vec::new());
    }

    #[test]
    fn searches_are_encoded() {
        let pages = web_pages("año & 100% c++", SearchEngine::Google);
        assert_eq!(pages[0].title, "Search Google for “año & 100% c++”");
        assert_eq!(
            pages[0].url,
            "https://www.google.com/search?q=a%C3%B1o%20%26%20100%25%20c%2B%2B"
        );
    }

    #[test]
    fn every_engine_is_found_by_its_name_and_searches_in_its_own_page() {
        for engine in SearchEngine::ALL {
            assert_eq!(SearchEngine::named(engine.name()), Some(engine));
            let page = web_pages("a b", engine).swap_remove(0);
            assert!(page.url.starts_with("https://") && page.url.ends_with("?q=a%20b"));
            assert!(page.title.contains(engine.name()));
        }
        assert_eq!(SearchEngine::named("AltaVista"), None);
    }
}

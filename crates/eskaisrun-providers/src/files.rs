//! Order of the files that the platform index finds.

/// Folders Windows indexes for itself: program data and shortcuts, already in Root Search.
const NOT_DOCUMENTS: [&str; 2] = [r"\AppData\", r"\Start Menu\"];

/// One file or folder in the results.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileEntry {
    pub path: String,
    pub is_folder: bool,
    /// Milliseconds since 1970, or 0 when unknown.
    pub modified_at: i64,
}

impl FileEntry {
    #[must_use]
    pub fn name(&self) -> &str {
        self.path.rsplit_once('\\').map_or(self.path.as_str(), |(_, name)| name)
    }

    #[must_use]
    pub fn folder(&self) -> &str {
        self.path.rsplit_once('\\').map_or("", |(folder, _)| folder)
    }

    /// Lowercase extension without the dot, or nothing for folders.
    #[must_use]
    pub fn extension(&self) -> String {
        match self.name().rsplit_once('.') {
            Some((stem, extension)) if !self.is_folder && !stem.is_empty() => {
                extension.to_lowercase()
            }
            _ => String::new(),
        }
    }
}

/// Best matches first. Equally good ones keep their order, which is last changed first.
#[must_use]
pub fn rank_files(query: &str, mut files: Vec<FileEntry>, limit: usize) -> Vec<FileEntry> {
    files.retain(|file| !NOT_DOCUMENTS.iter().any(|folder| file.path.contains(folder)));
    let query = query.trim().to_lowercase();
    if query.is_empty() {
        // Settings and shortcuts change by themselves; nobody looks for them as recent files.
        files.retain(|file| !file.name().starts_with('.') && file.extension() != "lnk");
    } else {
        files.sort_by_cached_key(|file| match_rank(&query, &file.name().to_lowercase()));
    }
    files.truncate(limit);
    files
}

fn match_rank(query: &str, name: &str) -> u8 {
    let stem = name.rsplit_once('.').map_or(name, |(stem, _)| stem);
    if name == query || stem == query {
        0
    } else if name.starts_with(query) {
        1
    } else if query.split_whitespace().all(|word| starts_a_word(word, name)) {
        2
    } else {
        3
    }
}

fn starts_a_word(word: &str, name: &str) -> bool {
    name.match_indices(word).any(|(at, _)| {
        name.get(..at)
            .and_then(|before| before.chars().next_back())
            .is_none_or(|previous| !previous.is_alphanumeric())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(path: &str) -> FileEntry {
        FileEntry { path: path.to_owned(), is_folder: false, modified_at: 0 }
    }

    fn ranked(query: &str, paths: &[&str]) -> Vec<String> {
        let files = paths.iter().map(|path| file(path)).collect();
        rank_files(query, files, 10).iter().map(|file| file.name().to_owned()).collect()
    }

    #[test]
    fn closer_names_come_first_and_ties_keep_the_newest_first() {
        let paths = [
            r"C:\a\my-reports.txt",
            r"C:\a\subreport.txt",
            r"C:\a\Report 2.txt",
            r"C:\a\Report 1.txt",
            r"C:\a\REPORT.docx",
        ];
        assert_eq!(
            ranked("report", &paths),
            ["REPORT.docx", "Report 2.txt", "Report 1.txt", "my-reports.txt", "subreport.txt"]
        );
    }

    #[test]
    fn every_word_counts_in_any_order() {
        let paths = [r"C:\a\prebudget 2026.xlsx", r"C:\a\2026 budget.xlsx"];
        assert_eq!(ranked("budget 2026", &paths), ["2026 budget.xlsx", "prebudget 2026.xlsx"]);
    }

    #[test]
    fn without_a_query_the_newest_stay_first() {
        assert_eq!(ranked(" ", &[r"C:\z.txt", r"C:\a.txt"]), ["z.txt", "a.txt"]);
    }

    #[test]
    fn settings_and_shortcuts_only_appear_when_searched_for() {
        let paths = [r"C:\me\.settings.json", r"C:\me\Settings.lnk", r"C:\me\settings.txt"];
        assert_eq!(ranked("", &paths), ["settings.txt"]);
        assert_eq!(ranked("settings", &paths).len(), 3);
    }

    #[test]
    fn program_data_and_shortcuts_are_left_out() {
        let paths = [
            r"C:\Users\me\AppData\Local\Packages",
            r"C:\ProgramData\Microsoft\Windows\Start Menu\Programs\Edge.lnk",
            r"C:\Users\me\notes.txt",
        ];
        assert_eq!(ranked("", &paths), ["notes.txt"]);
    }

    #[test]
    fn paths_split_into_name_folder_and_extension() {
        let report = file(r"C:\Users\me\Report.final.PDF");
        assert_eq!(report.name(), "Report.final.PDF");
        assert_eq!(report.folder(), r"C:\Users\me");
        assert_eq!(report.extension(), "pdf");
        assert_eq!(file(r"C:\.gitignore").extension(), "");
        assert_eq!(FileEntry { is_folder: true, ..file(r"C:\v1.2") }.extension(), "");
    }
}

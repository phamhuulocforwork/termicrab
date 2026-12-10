//! SFTP filename / extension search helpers (pure logic for tests).

use regex::Regex;

pub const SEARCH_LIMIT: usize = 200;

pub fn parse_extensions(raw: &str) -> Vec<String> {
    raw.split(',')
        .map(|s| s.trim().trim_start_matches('.'))
        .filter(|s| !s.is_empty())
        .map(|s| s.to_ascii_lowercase())
        .collect()
}

pub fn compile_name_pattern(query: &str, use_regex: bool) -> Result<Option<Regex>, String> {
    let query = query.trim();
    if query.is_empty() {
        return Ok(None);
    }
    if use_regex {
        Regex::new(query).map(Some).map_err(|err| err.to_string())
    } else {
        Regex::new(&format!("(?i){}", regex::escape(query)))
            .map(Some)
            .map_err(|err| err.to_string())
    }
}

pub fn name_matches(name: &str, pattern: &Option<Regex>) -> bool {
    let Some(re) = pattern else {
        return true;
    };
    re.is_match(name) || re.is_match(&name.to_ascii_lowercase())
}

pub fn extension_matches(name: &str, extensions: &[String], is_dir: bool) -> bool {
    if extensions.is_empty() {
        return true;
    }
    if is_dir {
        return true;
    }
    let lower = name.to_ascii_lowercase();
    extensions
        .iter()
        .any(|ext| lower.rsplit_once('.').is_some_and(|(_, suffix)| suffix == ext))
}

pub fn entry_matches(
    name: &str,
    is_dir: bool,
    name_pattern: &Option<Regex>,
    extensions: &[String],
) -> bool {
    extension_matches(name, extensions, is_dir) && name_matches(name, name_pattern)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn literal_name_is_case_insensitive() {
        let pattern = compile_name_pattern("readme", false).unwrap();
        assert!(entry_matches("README.md", false, &pattern, &[]));
        assert!(!entry_matches("other.txt", false, &pattern, &[]));
    }

    #[test]
    fn invalid_regex_returns_error() {
        assert!(compile_name_pattern("[", true).is_err());
    }

    #[test]
    fn extension_filter_skips_files_without_suffix() {
        let exts = parse_extensions("rs, md");
        assert!(entry_matches("main.rs", false, &None, &exts));
        assert!(!entry_matches("main.go", false, &None, &exts));
        assert!(entry_matches("src", true, &None, &exts));
    }
}
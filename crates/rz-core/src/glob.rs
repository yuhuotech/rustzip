//! Lightweight, allocation-minimal glob matching for archive include/exclude filters.
//!
//! Supports `*` (any characters within one path segment), `?` (single character within one
//! segment), and `**` (zero or more path segments). Paths and patterns are normalized to `/`.

use crate::{clean_path, is_within};

fn normalize_pattern(pattern: &str) -> String {
    pattern
        .trim()
        .replace('\\', "/")
        .split('/')
        .filter(|part| !part.is_empty() && *part != ".")
        .collect::<Vec<_>>()
        .join("/")
}

/// Matches a single path segment against a segment pattern supporting `*` and `?`.
fn segment_match(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    let (mut pi, mut ti) = (0usize, 0usize);
    let mut star_pi: Option<usize> = None;
    let mut star_ti = 0usize;

    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star_pi = Some(pi);
            pi += 1;
            star_ti = ti;
        } else if let Some(sp) = star_pi {
            pi = sp + 1;
            star_ti += 1;
            ti = star_ti;
        } else {
            return false;
        }
    }

    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

/// Matches path segments against pattern segments supporting `**` for zero or more segments.
fn segments_match(pattern: &[&str], path: &[&str]) -> bool {
    let mut dp = vec![vec![false; path.len() + 1]; pattern.len() + 1];
    dp[0][0] = true;
    for pi in 1..=pattern.len() {
        if pattern[pi - 1] == "**" {
            dp[pi][0] = dp[pi - 1][0];
        }
    }
    for pi in 1..=pattern.len() {
        for ti in 1..=path.len() {
            dp[pi][ti] = if pattern[pi - 1] == "**" {
                dp[pi - 1][ti] || dp[pi][ti - 1]
            } else {
                dp[pi - 1][ti - 1] && segment_match(pattern[pi - 1], path[ti - 1])
            };
        }
    }
    dp[pattern.len()][path.len()]
}

/// Returns `true` when `path` matches `pattern`.
///
/// Patterns without `/` match the basename of `path`; patterns containing `/` match the full
/// cleaned relative path with `**` spanning zero or more directories.
pub fn glob_match(pattern: &str, path: &str) -> bool {
    let pat = normalize_pattern(pattern);
    let clean = clean_path(path);
    if pat.is_empty() || clean.is_empty() {
        return false;
    }
    if !pat.contains('/') {
        let basename = clean.rsplit('/').next().unwrap_or(&clean);
        return segment_match(&pat, basename);
    }
    let pat_parts: Vec<&str> = pat.split('/').collect();
    let path_parts: Vec<&str> = clean.split('/').collect();
    segments_match(&pat_parts, &path_parts)
}

/// Returns `true` when `path` should be excluded by `pattern`.
///
/// Beyond [`glob_match`], a bare pattern without `/` (such as `.git`, `node_modules`, or `*.tmp`)
/// matches any path segment so excluding a folder also excludes everything inside it, and a
/// trailing `/**` also excludes the directory itself.
pub fn pattern_matches_exclude(pattern: &str, path: &str) -> bool {
    let pat = normalize_pattern(pattern);
    let clean = clean_path(path);
    if pat.is_empty() || clean.is_empty() {
        return false;
    }
    if !pat.contains('/') {
        return clean.split('/').any(|part| segment_match(&pat, part));
    }
    if let Some(prefix) = pat.strip_suffix("/**") {
        if !prefix.is_empty() && !prefix.contains(['*', '?']) && is_within(&clean, prefix) {
            return true;
        }
    }
    if !pat.contains(['*', '?']) && is_within(&clean, &pat) {
        return true;
    }
    let pat_parts: Vec<&str> = pat.split('/').collect();
    let path_parts: Vec<&str> = clean.split('/').collect();
    segments_match(&pat_parts, &path_parts)
}

/// Returns `true` when `path` satisfies an include `pattern`.
///
/// Literal directory prefixes without wildcards also include their descendants.
pub fn pattern_matches_include(pattern: &str, path: &str) -> bool {
    let pat = normalize_pattern(pattern);
    let clean = clean_path(path);
    if pat.is_empty() || clean.is_empty() {
        return false;
    }
    if !pat.contains(['*', '?']) && is_within(&clean, &pat) {
        return true;
    }
    if let Some(prefix) = pat.strip_suffix("/**") {
        if !prefix.is_empty() && !prefix.contains(['*', '?']) && is_within(&clean, prefix) {
            return true;
        }
    }
    glob_match(&pat, &clean)
}

/// Returns `true` if `path` passes the configured `include` and `exclude` pattern lists.
///
/// When `include` is empty, everything not matching `exclude` is allowed. Exclude rules always
/// take precedence over include rules.
pub fn filter_allows(path: &str, include: &[String], exclude: &[String]) -> bool {
    if exclude.iter().any(|pat| pattern_matches_exclude(pat, path)) {
        return false;
    }
    if include.is_empty() {
        return true;
    }
    include.iter().any(|pat| pattern_matches_include(pat, path))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn glob_matches_basenames_and_paths() {
        assert!(glob_match("*.rs", "src/main.rs"));
        assert!(glob_match("*.DS_Store", "a/b/.DS_Store"));
        assert!(!glob_match("*.rs", "src/main.rs.bak"));
        assert!(glob_match("file?.txt", "dir/file1.txt"));
        assert!(!glob_match("file?.txt", "dir/file12.txt"));
        assert!(glob_match("src/**/*.rs", "src/main.rs"));
        assert!(glob_match("src/**/*.rs", "src/a/b/lib.rs"));
        assert!(!glob_match("src/**/*.rs", "tests/lib.rs"));
        assert!(glob_match("文档/*.md", "文档/说明.md"));
        assert!(glob_match("src\\*\\*.rs", "src/sub/mod.rs"));
    }

    #[test]
    fn exclude_rules_prune_folders_and_descendants() {
        assert!(pattern_matches_exclude(".git", ".git"));
        assert!(pattern_matches_exclude(".git", "repo/.git/HEAD"));
        assert!(pattern_matches_exclude(
            "node_modules/**",
            "node_modules/pkg/index.js"
        ));
        assert!(pattern_matches_exclude("node_modules/**", "node_modules"));
        assert!(pattern_matches_exclude("*.log", "logs/app.log"));
        assert!(!pattern_matches_exclude("*.log", "logs/app.txt"));
    }

    #[test]
    fn filter_allows_combines_include_and_exclude_with_exclude_precedence() {
        let include = vec!["src/**".to_string(), "*.md".to_string()];
        let exclude = vec!["*.tmp".to_string(), "src/generated/**".to_string()];

        assert!(filter_allows("README.md", &include, &exclude));
        assert!(filter_allows("src/lib.rs", &include, &exclude));
        assert!(!filter_allows("src/generated/out.rs", &include, &exclude));
        assert!(!filter_allows("src/cache.tmp", &include, &exclude));
        assert!(!filter_allows("Cargo.toml", &include, &exclude));
    }
}

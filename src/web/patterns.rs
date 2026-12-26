use std::path::Path;

use ignore::overrides::{Override, OverrideBuilder};
use serde::Serialize;

use crate::find::composed_path;
use crate::text::{composed, expand_home};

/// What a search looks at. The patterns mean what they mean in VS Code.
pub struct Scope {
    files: Override,
    /// The folders that can have an included file in them, when all patterns name their place in the project.
    folders: Option<Override>,
}

/// What is wrong with the patterns, for the field of each.
#[derive(Debug, PartialEq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct Invalid {
    include: Option<String>,
    exclude: Option<String>,
}

/// One pattern without its commas and spaces.
struct Pattern {
    /// Its names between the slashes.
    parts: Vec<String>,
    /// Whether it starts at the project. All others count in every folder.
    has_place: bool,
}

impl Scope {
    /// Both texts can have several patterns with commas between them.
    pub fn new(project: &Path, include: &str, exclude: &str) -> Result<Self, Invalid> {
        let project = &composed_path(project);
        let mut files = OverrideBuilder::new(project);
        let included = add(&mut files, project, include, "");
        // The last one that fits counts, so what is excluded stays out.
        let excluded = add(&mut files, project, exclude, "!");
        let included = match (included, excluded) {
            (Ok(included), Ok(_)) => included,
            (included, excluded) => return Err(Invalid { include: included.err(), exclude: excluded.err() }),
        };
        let too_many = |_| Invalid { include: Some("These are too many patterns.".into()), exclude: None };

        let has_places = !included.is_empty() && included.iter().all(|pattern| pattern.has_place);
        let folders = has_places.then(|| {
            let mut folders = OverrideBuilder::new(project);
            for glob in included.iter().flat_map(Pattern::folders) {
                folders.add(&glob)?;
            }
            folders.build()
        });
        let folders = folders.transpose().map_err(too_many)?;
        Ok(Self { files: files.build().map_err(too_many)?, folders })
    }

    /// Whether to search a file, or to look into a folder.
    pub fn has(&self, path: &Path, is_folder: bool) -> bool {
        if self.files.is_empty() {
            return true;
        }
        let path = &composed_path(path);
        let is_left_out = |folders: &Override| is_folder && folders.matched(path, false).is_ignore();
        !self.files.matched(path, is_folder).is_ignore() && !self.folders.as_ref().is_some_and(is_left_out)
    }
}

/// Adds all patterns of a field, each for what has this name and for all that is in a folder with it.
fn add(files: &mut OverrideBuilder, project: &Path, field: &str, mark: &str) -> Result<Vec<Pattern>, String> {
    let mut patterns = Vec::new();
    for text in split(&composed(field), ',').into_iter().map(str::trim).filter(|text| !text.is_empty()) {
        let pattern = Pattern::new(project, text)?;
        let glob = pattern.glob();
        for glob in [format!("{mark}{glob}"), format!("{mark}{glob}/**")] {
            files.add(&glob).map_err(|error| {
                let reason = if let ignore::Error::Glob { err, .. } = error { err } else { error.to_string() };
                format!("Invalid pattern {text}: {}", reason.split(';').next().unwrap_or_default())
            })?;
        }
        patterns.push(pattern);
    }
    Ok(patterns)
}

/// Splits a text where no brace or bracket is open.
fn split(text: &str, separator: char) -> Vec<&str> {
    let (mut parts, mut start, mut braces, mut is_class) = (Vec::new(), 0, 0u32, false);
    for (at, character) in text.char_indices() {
        match character {
            '[' => is_class = true,
            ']' => is_class = false,
            '{' if !is_class => braces += 1,
            '}' if !is_class => braces = braces.saturating_sub(1),
            _ if character == separator && braces == 0 && !is_class => {
                parts.push(&text[start..at]);
                start = at + separator.len_utf8();
            }
            _ => {}
        }
    }
    parts.push(&text[start..]);
    parts
}

impl Pattern {
    fn new(project: &Path, text: &str) -> Result<Self, String> {
        let outside = || format!("{text} is outside of this project. Its own paths start with ./");
        let path = expand_home(text);
        let below = match path.strip_prefix(project) {
            Ok(below) => below.to_string_lossy().into_owned(),
            Err(_) if path.is_absolute() => return Err(outside()),
            Err(_) => text.to_string(),
        };
        let has_place = path.is_absolute() || text == "." || text.starts_with("./");
        let parts: Vec<String> = split(&below, '/').into_iter().filter(|part| !["", "."].contains(part)).map(String::from).collect();
        if parts.iter().any(|part| part == "..") { Err(outside()) } else { Ok(Self { parts, has_place }) }
    }

    fn glob(&self) -> String {
        let path = self.parts.join("/");
        match path.as_str() {
            "" => "/**".into(),
            _ if self.has_place => format!("/{path}"),
            // As in VS Code, `.ts` is meant as the end of a name.
            _ if path.starts_with('.') => format!("**/*{path}"),
            _ => format!("**/{path}"),
        }
    }

    /// The folders on the way to what a pattern with a place names, and all below it.
    fn folders(&self) -> Vec<String> {
        let (mut folders, mut path) = (Vec::new(), String::new());
        // From here on, a name can stand for several folders.
        let is_open = |part: &&String| part.contains("**") || part.contains('/');
        for part in self.parts.iter().take_while(|part| !is_open(part)) {
            path = format!("{path}/{part}");
            folders.push(path.clone());
        }
        folders.push(format!("{path}/**"));
        folders
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PATHS: &[&str] = &[
        ".github/ci.yml",
        "apps/one/main.py",
        "apps/one/test/a.ts",
        "apps/two/main.ts",
        "code.ts/a.py",
        "docs/apps",
        "lib/apps/one/x.py",
        "main.py",
        "src/a/include/b.h",
        "src/include",
    ];

    fn scope(include: &str, exclude: &str) -> Result<Scope, Invalid> {
        Scope::new(Path::new("/work"), include, exclude)
    }

    /// The paths that a search looks at, as the walker goes: a folder that is left out has nothing.
    fn searched(include: &str, exclude: &str) -> Vec<&'static str> {
        let scope = scope(include, exclude).unwrap();
        let is_walked =
            |path: &Path| path.ancestors().skip(1).take_while(|folder| *folder != "/work").all(|folder| scope.has(folder, true));
        let is_searched = |path: &&&str| {
            let path = Path::new("/work").join(path);
            is_walked(&path) && scope.has(&path, false)
        };
        PATHS.iter().filter(is_searched).copied().collect()
    }

    #[test]
    fn patterns_mean_what_they_mean_in_vs_code() {
        let python = ["apps/one/main.py", "code.ts/a.py", "lib/apps/one/x.py", "main.py"];
        for include in ["*.py", ".py", " , *.py ,", "**/*.py", "*.{py,rs}", "*.[pq]y"] {
            assert_eq!(searched(include, ""), python, "{include}");
        }
        let apps = ["apps/one/main.py", "apps/one/test/a.ts", "apps/two/main.ts", "docs/apps", "lib/apps/one/x.py"];
        for include in ["apps", "apps/", "ap*s", "**/apps"] {
            assert_eq!(searched(include, ""), apps, "{include}");
        }
        assert_eq!(searched("apps/one", ""), ["apps/one/main.py", "apps/one/test/a.ts", "lib/apps/one/x.py"]);
        assert_eq!(
            searched("apps/{one/test,two}, main.py", "lib"),
            ["apps/one/main.py", "apps/one/test/a.ts", "apps/two/main.ts", "main.py"]
        );
        assert_eq!(searched("*.ts", "test"), ["apps/two/main.ts", "code.ts/a.py"]);
        assert_eq!(searched("src/**/include", ""), ["src/a/include/b.h", "src/include"]);
        assert_eq!(searched(".github", ""), [".github/ci.yml"]);
        for include in ["", ".", "./", "**", "*", "/work"] {
            assert_eq!(searched(include, ""), PATHS, "{include}");
        }
        assert_eq!(searched("", "apps, *.py, ./src"), [".github/ci.yml"]);
        assert_eq!(searched("main.py", "main.py"), [""; 0]);
    }

    #[test]
    fn a_folder_without_a_match_is_not_walked() {
        let paths = ["apps/one/main.py", "apps/one/test/a.ts"];
        for include in ["./apps/one", "/work/apps/one/", "./ap*/one", "./apps/{one,three}", ".//apps/./one"] {
            assert_eq!(searched(include, ""), paths, "{include}");
            let scope = scope(include, "").unwrap();
            let walks = |folder: &str| scope.has(&Path::new("/work").join(folder), true);
            assert_eq!(["apps", "apps/one", "apps/one/test", "apps/two", "lib", "src"].map(walks), [true, true, true, false, false, false]);
        }
        assert_eq!(searched("./apps/**/main.*", ""), ["apps/one/main.py", "apps/two/main.ts"]);
        assert_eq!(searched("./{apps/one,src}/**", "test"), ["apps/one/main.py", "src/a/include/b.h", "src/include"]);
        assert_eq!(searched("./src, main.py", ""), ["apps/one/main.py", "main.py", "src/a/include/b.h", "src/include"]);
        assert!(!scope("", "lib").unwrap().has(Path::new("/work/lib"), true));
    }

    #[test]
    fn a_wrong_pattern_is_named_at_its_field() {
        let wrong = |include: &str, exclude: &str| scope(include, exclude).err().map(|wrong| (wrong.include, wrong.exclude));
        let reason = |text: &str| Some(text.to_string());
        assert_eq!(wrong("a, {b,c", ""), Some((reason("Invalid pattern {b,c: unclosed alternate group"), None)));
        assert_eq!(wrong("a", "[b"), Some((None, reason("Invalid pattern [b: unclosed character class"))));
        assert_eq!(wrong("[z-a]", ""), Some((reason("Invalid pattern [z-a]: invalid range"), None)));
        for outside in ["../other", "/src", "./a/../../b", "~"] {
            let error = format!("{outside} is outside of this project. Its own paths start with ./");
            assert_eq!(wrong(outside, outside), Some((Some(error.clone()), Some(error))));
        }
    }
}

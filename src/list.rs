//! `reel list`

use crate::state::Entry;

pub fn render(entries: &[Entry]) -> String {
    if entries.is_empty() {
        return "reel doesn't manage any desktop entries yet\n".into();
    }
    let mut rows = vec![["TOOL", "VERSION", "PACKAGE", "PATH"].map(String::from)];
    let mut entries: Vec<_> = entries.iter().collect();
    entries.sort_by_key(|e| (&e.tool, &e.path));
    rows.extend(entries.into_iter().map(|e| {
        [
            e.tool.clone(),
            e.version.clone(),
            e.package.clone(),
            e.path.display().to_string(),
        ]
    }));
    let width = |column: usize| {
        rows.iter()
            .map(|row| row[column].chars().count())
            .max()
            .unwrap_or(0)
    };
    let (a, b, c) = (width(0), width(1), width(2));
    rows.iter()
        .map(|[tool, version, package, path]| {
            format!("{tool:a$}  {version:b$}  {package:c$}  {path}\n")
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::Kind;

    #[test]
    fn table() {
        assert!(render(&[]).contains("doesn't manage"));
        let entry = Entry {
            path: "/a/disktree.desktop".into(),
            root: None,
            kind: Kind::File,
            hash: String::new(),
            package: "tobi/disktree".into(),
            tool: "aqua:disktree".into(),
            version: "0.11.0".into(),
            bundle_id: None,
            bundle_version: None,
            pending: None,
        };
        assert_eq!(
            render(&[entry]),
            "TOOL           VERSION  PACKAGE        PATH\n\
             aqua:disktree  0.11.0   tobi/disktree  /a/disktree.desktop\n"
        );
    }
}

use pdf::{parse, Value};

fn main() {
    let corpus = std::path::Path::new("/Users/mulgogi/src/eikogram/pdf-testsuite/corpus");
    let mut ok = 0;
    let mut differ = 0;
    for entry in walk(corpus) {
        let bytes = std::fs::read(&entry).unwrap();
        let relative = entry
            .strip_prefix(corpus)
            .unwrap()
            .to_string_lossy()
            .to_string();
        match parse(&bytes) {
            Ok(document) => {
                let version = document.version.clone();
                let xref = document.xref.as_ref().map(|s| s.entries.len()).unwrap_or(0);
                let pages = count_pages(&document);
                println!("ok    {relative} version={version:?} xref={xref} pages={pages:?}");
                ok += 1;
            }
            Err(error) => {
                println!("error {relative} {error}");
                differ += 1;
            }
        }
    }
    println!("--- ok={ok} errors={differ}");
}

fn count_pages(document: &pdf::Document) -> Option<usize> {
    let root = document.trailer.as_ref()?.get(b"Root")?;
    let catalog = document.object(root_reference(root)?, 0)?;
    let pages_ref = catalog.value.get(b"Pages")?;
    let pages = document.object(root_reference(pages_ref)?, 0)?;
    match pages.value.get(b"Count")? {
        Value::Integer(count) => Some(*count as usize),
        _ => None,
    }
}

fn root_reference(value: &Value) -> Option<i64> {
    match value {
        Value::Reference { oid, .. } => Some(*oid),
        _ => None,
    }
}

fn walk(dir: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            out.extend(walk(&path));
        } else if path.extension().is_some_and(|e| e == "pdf") {
            out.push(path);
        }
    }
    out.sort();
    out
}

//! Import graphs. Resolution rules match the Python resolvers, including the
//! cases where a prefix has to exist in the project before an edge is kept.

use crate::lang::blank::{strip_c_comments, strip_hash_comments, strip_php_comments};
use crate::walk::{collect_files, is_ignored_dir, norm_slash, read_lossy};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

pub fn imports(language: &str, root: &Path) -> BTreeMap<String, Vec<String>> {
    match language {
        "python" => python_imports(root),
        "typescript" => ts_imports(root, &[".ts", ".tsx", ".js", ".jsx", ".mts", ".mjs"]),
        "javascript" => ts_imports(root, &[".js", ".jsx", ".mjs"]),
        "go" => go_imports(root),
        "rust" => rust_imports(root),
        "cpp" | "c" => cpp_imports(root),
        "java" | "kotlin" => java_imports(root),
        "csharp" => csharp_imports(root),
        "ruby" => ruby_imports(root),
        "php" => php_imports(root),
        "swift" => swift_imports(root),
        "dart" => dart_imports(root),
        "zig" => zig_imports(root),
        _ => BTreeMap::new(),
    }
}

/// Python modules by dotted name, and what each package `__init__.py`
/// re-exports. A file is known by its path (`pkg/sub/mod.py` is
/// `pkg.sub.mod`, `pkg/__init__.py` is `pkg`), and also without a leading
/// `src/` (the src layout), and under the analyzed directory's own name when
/// that directory is itself a package (it has an `__init__.py`), so a scoped
/// analysis still resolves `import pkg.x`.
pub(crate) struct PyIndex {
    modules: BTreeMap<String, String>,
    /// package `__init__.py` -> (name it re-exports -> file that defines
    /// it), from the package's `from .x import a, b` lines.
    exports: BTreeMap<String, BTreeMap<String, String>>,
}

impl PyIndex {
    pub(crate) fn build(
        root: &Path,
        files: &[String],
        read: impl Fn(&str) -> Option<String>,
    ) -> PyIndex {
        let mut modules = BTreeMap::new();
        let mut alias = BTreeMap::new();
        let own = root
            .join("__init__.py")
            .is_file()
            .then(|| root.file_name().map(|n| n.to_string_lossy().into_owned()))
            .flatten();
        for rel in files {
            let module = module_of(rel);
            if let Some(rest) = module.strip_prefix("src.") {
                alias.insert(rest.to_string(), rel.clone());
            }
            if let Some(name) = &own {
                let full = if module.is_empty() {
                    name.clone()
                } else {
                    format!("{name}.{module}")
                };
                alias.insert(full, rel.clone());
            }
            modules.insert(module, rel.clone());
        }
        // A real module path wins over an alias that spells the same name.
        for (name, rel) in alias {
            modules.entry(name).or_insert(rel);
        }
        let mut index = PyIndex {
            modules,
            exports: BTreeMap::new(),
        };
        let mut exports = BTreeMap::new();
        for rel in files.iter().filter(|r| r.ends_with("__init__.py")) {
            let Some(source) = read(rel) else { continue };
            let mut names = BTreeMap::new();
            for stmt in python_import_stmts(&source) {
                let Some(base) = index.base(&stmt, rel) else {
                    continue;
                };
                for name in stmt.names.iter().filter(|n| n.as_str() != "*") {
                    if let Some(file) = index
                        .modules
                        .get(&join(&base, name))
                        .or_else(|| index.longest(&base))
                    {
                        if file != rel {
                            names.insert(name.clone(), file.clone());
                        }
                    }
                }
            }
            if !names.is_empty() {
                exports.insert(rel.clone(), names);
            }
        }
        index.exports = exports;
        index
    }

    /// The absolute module a statement names: `from ..x import y` in
    /// `pkg/sub/m.py` is `pkg.x`. None when the dots climb above the root.
    fn base(&self, stmt: &PyImport, rel: &str) -> Option<String> {
        if stmt.level == 0 {
            return Some(stmt.module.clone());
        }
        let mut package: Vec<&str> = rel.trim_end_matches(".py").split('/').collect();
        // A module's package is its directory; an __init__.py is its package.
        package.pop();
        for _ in 1..stmt.level {
            package.pop()?;
        }
        let mut parts: Vec<&str> = package;
        if !stmt.module.is_empty() {
            parts.extend(stmt.module.split('.'));
        }
        Some(parts.join("."))
    }

    /// The longest known prefix of a dotted name (`a.b.c` -> a/b.py).
    fn longest(&self, name: &str) -> Option<&String> {
        let parts: Vec<&str> = name.split('.').collect();
        (1..=parts.len())
            .rev()
            .find_map(|n| self.modules.get(&parts[..n].join(".")))
    }

    /// `from pkg import name` names pkg/name.py when that module exists, else
    /// the file pkg/__init__.py re-exports it from, else pkg/__init__.py.
    fn imported(&self, base: &str, name: &str, deps: &mut BTreeSet<String>) {
        if name != "*" {
            if let Some(file) = self.modules.get(&join(base, name)) {
                deps.insert(file.clone());
                return;
            }
            if let Some(file) = self.reexport(base, name) {
                deps.insert(file);
                return;
            }
        }
        if let Some(file) = self.longest(base) {
            deps.insert(file.clone());
        }
    }

    /// Follow `__init__.py` re-exports, a package of packages included
    /// (at most four hops).
    fn reexport(&self, package: &str, name: &str) -> Option<String> {
        let mut file = self
            .exports
            .get(self.modules.get(package)?)?
            .get(name)?
            .clone();
        for _ in 0..4 {
            match self.exports.get(&file).and_then(|names| names.get(name)) {
                Some(next) => file = next.clone(),
                None => break,
            }
        }
        Some(file)
    }
}

fn module_of(rel: &str) -> String {
    let module = rel.trim_end_matches(".py").replace('/', ".");
    match module.strip_suffix("__init__") {
        Some(stripped) => stripped.trim_end_matches('.').to_string(),
        None => module,
    }
}

fn join(base: &str, name: &str) -> String {
    if base.is_empty() {
        name.to_string()
    } else {
        format!("{base}.{name}")
    }
}

/// The project files `rel` imports. `import a.b` names the longest known
/// prefix of `a.b`. `from m import x` (relative `from .m import x` and
/// `from . import x` too) names m.x when it is a module, else the file m's
/// `__init__.py` re-exports x from, else m.
pub(crate) fn python_file_deps(source: &str, rel: &str, index: &PyIndex) -> BTreeSet<String> {
    let mut deps = BTreeSet::new();
    for stmt in python_import_stmts(source) {
        let Some(base) = index.base(&stmt, rel) else {
            continue;
        };
        if stmt.from {
            for name in &stmt.names {
                index.imported(&base, name, &mut deps);
            }
        } else if let Some(file) = index.longest(&base) {
            deps.insert(file.clone());
        }
    }
    deps.remove(rel);
    deps
}

fn python_imports(root: &Path) -> BTreeMap<String, Vec<String>> {
    let files = collect_files(root, &[".py"]);
    let index = PyIndex::build(root, &files, |rel| read_lossy(&root.join(rel)));
    let mut found = Vec::new();
    let workers = worker_count(files.len());
    std::thread::scope(|scope| {
        let mut joins = Vec::with_capacity(workers);
        for worker in 0..workers {
            let files = &files;
            let index = &index;
            joins.push(scope.spawn(move || {
                let mut local = Vec::new();
                for (i, rel) in files.iter().enumerate() {
                    if i % workers != worker {
                        continue;
                    }
                    let Some(source) = read_lossy(&root.join(rel)) else {
                        continue;
                    };
                    let deps = python_file_deps(&source, rel, index);
                    if !deps.is_empty() {
                        local.push((rel.clone(), deps));
                    }
                }
                local
            }));
        }
        for join in joins {
            if let Ok(local) = join.join() {
                found.extend(local);
            }
        }
    });
    found.sort_by(|a, b| a.0.cmp(&b.0));
    found
        .into_iter()
        .map(|(rel, deps)| (rel, deps.into_iter().collect()))
        .collect()
}

fn worker_count(files: usize) -> usize {
    let cpus = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1);
    cpus.clamp(1, files.max(1))
}

/// One import statement: `import a.b` (from: false, module a.b) or
/// `from ..m import x, y` (from: true, level 2, module m, names x, y).
#[derive(Debug, PartialEq)]
pub(crate) struct PyImport {
    from: bool,
    level: usize,
    module: String,
    names: Vec<String>,
}

fn python_import_stmts(source: &str) -> Vec<PyImport> {
    let tokens = crate::lang::python::lex::lex(source);
    let text = |i: usize| token_text(source, &tokens[i]);
    let mut out = Vec::new();
    let mut i = 0;
    while i < tokens.len() {
        skip_trivia(source, &tokens, &mut i);
        if i >= tokens.len() {
            break;
        }
        let word = text(i);
        if word == "from" {
            i += 1;
            skip_trivia(source, &tokens, &mut i);
            let mut level = 0;
            while i < tokens.len() && !text(i).is_empty() && text(i).chars().all(|c| c == '.') {
                level += text(i).len();
                i += 1;
                skip_trivia(source, &tokens, &mut i);
            }
            let module = if i < tokens.len() && text(i) == "import" {
                String::new()
            } else {
                dotted(source, &tokens, &mut i).unwrap_or_default()
            };
            skip_trivia(source, &tokens, &mut i);
            // `raise E from err` and `yield from it` are not imports.
            if i >= tokens.len() || text(i) != "import" || (level == 0 && module.is_empty()) {
                continue;
            }
            i += 1;
            let mut names = Vec::new();
            let mut parens = false;
            while i < tokens.len() {
                let t = text(i);
                if t == "(" {
                    parens = true;
                    i += 1;
                    continue;
                }
                if t == ")" {
                    i += 1;
                    break;
                }
                if t == ","
                    || t.starts_with('\\')
                    || t.starts_with('#')
                    || (t.chars().all(|c| c.is_whitespace())
                        && (parens || !t.contains(['\n', '\r'])))
                {
                    i += 1;
                    continue;
                }
                if t == "*" {
                    names.push("*".to_string());
                    i += 1;
                    continue;
                }
                if t.chars()
                    .next()
                    .is_some_and(|c| c.is_alphabetic() || c == '_')
                {
                    if t == "as" {
                        i += 1;
                        skip_inline(source, &tokens, &mut i);
                        i += 1;
                        continue;
                    }
                    names.push(t.to_string());
                    i += 1;
                    continue;
                }
                break;
            }
            out.push(PyImport {
                from: true,
                level,
                module,
                names,
            });
        } else if word == "import" {
            i += 1;
            loop {
                skip_trivia(source, &tokens, &mut i);
                let Some(name) = dotted(source, &tokens, &mut i) else {
                    break;
                };
                out.push(PyImport {
                    from: false,
                    level: 0,
                    module: name,
                    names: Vec::new(),
                });
                skip_inline(source, &tokens, &mut i);
                skip_alias(source, &tokens, &mut i);
                skip_inline(source, &tokens, &mut i);
                if i < tokens.len() && text(i) == "," {
                    i += 1;
                    continue;
                }
                break;
            }
        } else {
            i += 1;
        }
    }
    out
}

/// Spaces and comments, not a line end.
fn skip_inline(source: &str, tokens: &[crate::syntax::cst::Token], i: &mut usize) {
    while *i < tokens.len() {
        let t = token_text(source, &tokens[*i]);
        if t.starts_with('\\')
            || (t.chars().all(|c| c.is_whitespace()) && !t.contains(['\n', '\r']) && !t.is_empty())
        {
            *i += 1;
        } else {
            break;
        }
    }
}

fn skip_trivia(source: &str, tokens: &[crate::syntax::cst::Token], i: &mut usize) {
    while *i < tokens.len() {
        let text = token_text(source, &tokens[*i]);
        if text.chars().all(|c| c.is_whitespace()) || text.starts_with('#') {
            *i += 1;
        } else {
            break;
        }
    }
}

fn token_text<'a>(source: &'a str, token: &crate::syntax::cst::Token) -> &'a str {
    source
        .get(token.start as usize..token.end as usize)
        .unwrap_or("")
}

fn dotted(source: &str, tokens: &[crate::syntax::cst::Token], i: &mut usize) -> Option<String> {
    let mut parts = Vec::new();
    while *i < tokens.len() {
        skip_inline(source, tokens, i);
        if *i >= tokens.len() {
            break;
        }
        let text = token_text(source, &tokens[*i]);
        if text
            .chars()
            .next()
            .is_some_and(|c| c.is_alphabetic() || c == '_')
            && text != "import"
        {
            parts.push(text.to_string());
            *i += 1;
            if *i < tokens.len() && token_text(source, &tokens[*i]) == "." {
                *i += 1;
                continue;
            }
            break;
        }
        break;
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join("."))
    }
}

fn skip_alias(source: &str, tokens: &[crate::syntax::cst::Token], i: &mut usize) {
    if *i < tokens.len() && token_text(source, &tokens[*i]) == "as" {
        *i += 1;
        skip_inline(source, tokens, i);
        if *i < tokens.len() {
            *i += 1;
        }
    }
}

fn go_imports(root: &Path) -> BTreeMap<String, Vec<String>> {
    let (module, mod_dir) = read_go_mod(root);
    let Some(module) = module else {
        return BTreeMap::new();
    };
    let scope = root
        .strip_prefix(&mod_dir)
        .ok()
        .map(crate::walk::to_slash)
        .unwrap_or_default();
    let mut prefix = format!("{module}/");
    if !scope.is_empty() && scope != "." {
        prefix = format!("{module}/{scope}/");
    }
    let mut dir_files: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut sources = BTreeMap::new();
    for file in crate::walk::walk_sources(root, &[".go"]) {
        sources.insert(file.rel.clone(), strip_c_comments(&file.source));
        if !file.rel.ends_with("_test.go") {
            let dir = parent(&file.rel);
            dir_files.entry(dir).or_default().push(file.rel);
        }
    }
    let mut graph = BTreeMap::new();
    for (rel, src) in &sources {
        let mut deps = BTreeSet::new();
        for imp in go_import_paths(src) {
            if let Some(rest) = imp.strip_prefix(&prefix) {
                for dep in dir_files.get(rest).into_iter().flatten() {
                    if dep != rel {
                        deps.insert(dep.clone());
                    }
                }
            }
        }
        if !deps.is_empty() {
            graph.insert(rel.clone(), deps.into_iter().collect());
        }
    }
    graph
}

fn go_import_paths(src: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = src;
    while let Some(at) = rest.find("import") {
        let after = &rest[at + "import".len()..];
        let trimmed = after.trim_start();
        if trimmed.starts_with('(') {
            if let Some(end) = trimmed.find(')') {
                for quoted in quoted_strings(&trimmed[1..end]) {
                    out.push(quoted);
                }
                rest = &trimmed[end + 1..];
                continue;
            }
        }
        if trimmed.starts_with('"') {
            if let Some(path) = one_string(trimmed) {
                out.push(path);
            }
        }
        rest = if after.is_empty() {
            ""
        } else {
            &after[1.min(after.len())..]
        };
        if rest.is_empty() {
            break;
        }
    }
    out
}

fn quoted_strings(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(start) = rest.find('"') {
        let body = &rest[start + 1..];
        if let Some(end) = body.find('"') {
            out.push(body[..end].to_string());
            rest = &body[end + 1..];
        } else {
            break;
        }
    }
    out
}

fn one_string(text: &str) -> Option<String> {
    let body = text.strip_prefix('"')?;
    Some(body[..body.find('"')?].to_string())
}

fn read_go_mod(root: &Path) -> (Option<String>, std::path::PathBuf) {
    let mut current = root.to_path_buf();
    for _ in 0..20 {
        let go_mod = current.join("go.mod");
        if go_mod.is_file() {
            if let Some(text) = read_lossy(&go_mod) {
                for line in text.lines() {
                    if let Some(rest) = line.trim().strip_prefix("module ") {
                        return (
                            Some(rest.split_whitespace().next().unwrap_or("").to_string()),
                            current,
                        );
                    }
                }
            }
            return (None, current);
        }
        if !current.pop() {
            break;
        }
    }
    (None, root.to_path_buf())
}

fn rust_imports(root: &Path) -> BTreeMap<String, Vec<String>> {
    crate::lang::rust_mods::rust_imports(root)
}

fn cpp_imports(root: &Path) -> BTreeMap<String, Vec<String>> {
    let exts = [".c", ".cpp", ".cc", ".cxx", ".h", ".hpp", ".hxx"];
    let files: BTreeSet<String> = collect_files(root, &exts).into_iter().collect();
    let mut graph = BTreeMap::new();
    for rel in &files {
        let Some(src) = read_lossy(&root.join(rel)).map(|s| strip_c_comments(&s)) else {
            continue;
        };
        let mut deps = BTreeSet::new();
        let mut rest = src.as_str();
        while let Some(at) = rest.find("#include") {
            let after = rest[at + "#include".len()..].trim_start();
            if let Some(path) = after.strip_prefix('"').and_then(|s| s.split('"').next()) {
                let dir = parent(rel);
                for base in [dir.as_str(), ""] {
                    let candidate = if base.is_empty() {
                        path.to_string()
                    } else {
                        norm_slash(&format!("{base}/{path}"))
                    };
                    if files.contains(&candidate) && candidate != *rel {
                        deps.insert(candidate);
                        break;
                    }
                }
            }
            rest = &rest[at + 8..];
        }
        if !deps.is_empty() {
            graph.insert(rel.clone(), deps.into_iter().collect());
        }
    }
    graph
}

fn java_imports(root: &Path) -> BTreeMap<String, Vec<String>> {
    namespace_imports(root, &[".java", ".kt", ".kts"], "package", true)
}

fn csharp_imports(root: &Path) -> BTreeMap<String, Vec<String>> {
    let exts = [".cs"];
    let (ns_to_files, sources) = namespaces(root, &exts, "namespace", None);
    let mut graph = BTreeMap::new();
    for (rel, src) in sources {
        let mut deps = BTreeSet::new();
        for line in src.lines() {
            if let Some(rest) = line.trim().strip_prefix("using ") {
                if let Some(name) = rest.trim().strip_suffix(';') {
                    resolve_ns(name.trim(), &ns_to_files, &rel, &mut deps);
                }
            }
        }
        if !deps.is_empty() {
            graph.insert(rel, deps.into_iter().collect());
        }
    }
    graph
}

fn namespace_imports(
    root: &Path,
    exts: &[&str],
    keyword: &str,
    siblings: bool,
) -> BTreeMap<String, Vec<String>> {
    let roots = java_source_roots(root);
    let (ns_to_files, sources) = namespaces(root, exts, keyword, Some(&roots));
    let mut graph = BTreeMap::new();
    for (rel, src) in sources {
        let mut deps = BTreeSet::new();
        for line in src.lines() {
            let trimmed = line.trim();
            let rest = trimmed
                .strip_prefix("import")
                .or_else(|| trimmed.strip_prefix("import static"));
            if let Some(rest) = rest {
                let rest = rest.trim().trim_end_matches(';').trim();
                let name = rest.split_whitespace().next().unwrap_or("");
                if !name.is_empty() {
                    resolve_ns(name, &ns_to_files, &rel, &mut deps);
                }
            }
        }
        if deps.is_empty() && siblings {
            if let Some(pkg) = package_name(&src, keyword) {
                for sibling in ns_to_files.get(&pkg).into_iter().flatten() {
                    if sibling != &rel {
                        deps.insert(sibling.clone());
                    }
                }
            }
        }
        if !deps.is_empty() {
            graph.insert(rel, deps.into_iter().collect());
        }
    }
    graph
}

fn package_name(src: &str, keyword: &str) -> Option<String> {
    for line in src.lines() {
        if let Some(rest) = line.trim().strip_prefix(keyword) {
            if rest.starts_with(char::is_whitespace) {
                let name = rest.trim().trim_end_matches(';').trim();
                if !name.is_empty() {
                    return Some(name.to_string());
                }
            }
        }
    }
    None
}

fn namespaces(
    root: &Path,
    exts: &[&str],
    keyword: &str,
    source_roots: Option<&[std::path::PathBuf]>,
) -> (BTreeMap<String, Vec<String>>, BTreeMap<String, String>) {
    let mut ns = BTreeMap::new();
    let mut sources = BTreeMap::new();
    let roots: Vec<&Path> = source_roots
        .map(|r| r.iter().map(|p| p.as_path()).collect())
        .unwrap_or_else(|| vec![root]);
    for src_root in roots {
        if !src_root.exists() {
            continue;
        }
        for file in crate::walk::walk_sources(src_root, exts) {
            let rel = if src_root == root {
                file.rel.clone()
            } else {
                let full = src_root.join(&file.rel);
                crate::walk::rel_slash(&full, root)
            };
            let stripped = strip_c_comments(&file.source);
            if let Some(pkg) = package_name(&stripped, keyword) {
                ns.entry(pkg).or_insert_with(Vec::new).push(rel.clone());
            }
            sources.insert(rel, stripped);
        }
    }
    (ns, sources)
}

fn resolve_ns(
    import_path: &str,
    ns: &BTreeMap<String, Vec<String>>,
    rel: &str,
    deps: &mut BTreeSet<String>,
) {
    let parts: Vec<&str> = import_path.split('.').collect();
    for n in (1..=parts.len()).rev() {
        let prefix = parts[..n].join(".");
        if let Some(files) = ns.get(&prefix) {
            for dep in files {
                if dep != rel {
                    deps.insert(dep.clone());
                }
            }
            return;
        }
    }
}

fn java_source_roots(root: &Path) -> Vec<std::path::PathBuf> {
    let mut roots = Vec::new();
    if root.join("build.gradle").is_file() || root.join("build.gradle.kts").is_file() {
        for candidate in [
            "src/main/java",
            "src/main/kotlin",
            "src/test/java",
            "src/test/kotlin",
        ] {
            let full = root.join(candidate);
            if full.is_dir() {
                roots.push(full);
            }
        }
    }
    if roots.is_empty() && root.join("pom.xml").is_file() {
        for candidate in ["src/main/java", "src/test/java"] {
            let full = root.join(candidate);
            if full.is_dir() {
                roots.push(full);
            }
        }
    }
    if roots.is_empty() {
        roots.push(root.to_path_buf());
    }
    roots
}

fn ruby_imports(root: &Path) -> BTreeMap<String, Vec<String>> {
    let files: BTreeSet<String> = collect_files(root, &[".rb"]).into_iter().collect();
    let mut stem = BTreeMap::new();
    let mut base = BTreeMap::new();
    for rel in &files {
        let s = rel.trim_end_matches(".rb");
        stem.insert(s.to_string(), rel.clone());
        base.entry(s.rsplit('/').next().unwrap_or(s).to_string())
            .or_insert_with(|| rel.clone());
    }
    let mut graph = BTreeMap::new();
    for rel in &files {
        let Some(src) = read_lossy(&root.join(rel)).map(|s| strip_hash_comments(&s)) else {
            continue;
        };
        let mut deps = BTreeSet::new();
        for req in ruby_requires(&src) {
            if let Some(hit) = stem.get(&req).or_else(|| base.get(&req)) {
                if hit != rel {
                    deps.insert(hit.clone());
                }
            }
        }
        if !deps.is_empty() {
            graph.insert(rel.clone(), deps.into_iter().collect());
        }
    }
    graph
}

fn ruby_requires(src: &str) -> Vec<String> {
    let mut out = Vec::new();
    for marker in ["require_relative", "require"] {
        let mut rest = src;
        while let Some(at) = rest.find(marker) {
            let after = rest[at + marker.len()..].trim_start();
            if let Some(path) = after
                .strip_prefix('"')
                .and_then(|s| s.split('"').next())
                .or_else(|| after.strip_prefix('\'').and_then(|s| s.split('\'').next()))
            {
                out.push(path.to_string());
            }
            rest = &rest[at + marker.len()..];
        }
    }
    out
}

fn php_imports(root: &Path) -> BTreeMap<String, Vec<String>> {
    let (ns, sources) = namespaces(root, &[".php"], "namespace", None);
    let dot: BTreeMap<String, Vec<String>> = ns
        .into_iter()
        .map(|(k, v)| (k.replace('\\', "."), v))
        .collect();
    let mut graph = BTreeMap::new();
    for (rel, src) in sources {
        let src = strip_php_comments(&src);
        let mut deps = BTreeSet::new();
        for line in src.lines() {
            let trimmed = line.trim();
            if let Some(rest) = trimmed.strip_prefix("use ") {
                let rest = rest.trim().trim_end_matches(';').trim();
                resolve_ns(&rest.replace('\\', "."), &dot, &rel, &mut deps);
            }
        }
        if !deps.is_empty() {
            graph.insert(rel, deps.into_iter().collect());
        }
    }
    graph
}

fn swift_imports(root: &Path) -> BTreeMap<String, Vec<String>> {
    let files: BTreeSet<String> = collect_files(root, &[".swift"]).into_iter().collect();
    let mut modules: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for dirname in ["Sources", "Tests"] {
        let dir = root.join(dirname);
        if !dir.is_dir() {
            continue;
        }
        if let Ok(entries) = std::fs::read_dir(&dir) {
            for entry in entries.flatten() {
                if entry.path().is_dir() {
                    let name = entry.file_name().to_string_lossy().into_owned();
                    if is_ignored_dir(&name) {
                        continue;
                    }
                    let prefix = format!("{dirname}/{name}/");
                    let matched: Vec<String> = files
                        .iter()
                        .filter(|f| f.starts_with(&prefix))
                        .cloned()
                        .collect();
                    if !matched.is_empty() {
                        modules.insert(name, matched);
                    }
                }
            }
        }
    }
    if modules.is_empty() {
        for rel in &files {
            let parts: Vec<&str> = rel.split('/').collect();
            if parts.len() >= 2 {
                modules
                    .entry(parts[parts.len() - 2].to_string())
                    .or_default()
                    .push(rel.clone());
            }
        }
    }
    let mut graph = BTreeMap::new();
    for rel in &files {
        let Some(src) = read_lossy(&root.join(rel)).map(|s| strip_c_comments(&s)) else {
            continue;
        };
        let mut deps = BTreeSet::new();
        for line in src.lines() {
            if let Some(rest) = line.trim().strip_prefix("import ") {
                let name = rest.split_whitespace().next().unwrap_or("");
                for dep in modules.get(name).into_iter().flatten() {
                    if dep != rel {
                        deps.insert(dep.clone());
                    }
                }
            }
        }
        if !deps.is_empty() {
            graph.insert(rel.clone(), deps.into_iter().collect());
        }
    }
    graph
}

fn dart_imports(root: &Path) -> BTreeMap<String, Vec<String>> {
    let files: BTreeSet<String> = collect_files(root, &[".dart"]).into_iter().collect();
    let mut graph = BTreeMap::new();
    for rel in &files {
        let Some(src) = read_lossy(&root.join(rel)).map(|s| strip_c_comments(&s)) else {
            continue;
        };
        let mut deps = BTreeSet::new();
        let mut rest = src.as_str();
        while let Some(at) = rest.find("import") {
            let after = rest[at + 6..].trim_start();
            if let Some(path) = quote_either(after) {
                let path = path.split("package:").last().unwrap_or(path);
                let _path = path.rsplit_once('/').map(|(_, _tail)| path).unwrap_or(path);
                let _ = path;
                let cleaned = after_package(quote_either(after).unwrap_or(""));
                if files.contains(&cleaned) && cleaned != *rel {
                    deps.insert(cleaned);
                } else {
                    let base = norm_slash(&format!("{}/{}", parent(rel), cleaned));
                    if files.contains(&base) && base != *rel {
                        deps.insert(base);
                    }
                }
            }
            rest = &rest[at + 6..];
        }
        if !deps.is_empty() {
            graph.insert(rel.clone(), deps.into_iter().collect());
        }
    }
    graph
}

fn after_package(path: &str) -> String {
    if let Some(rest) = path.strip_prefix("package:") {
        rest.split_once('/')
            .map(|(_, tail)| tail.to_string())
            .unwrap_or_else(|| rest.to_string())
    } else {
        path.to_string()
    }
}

fn zig_imports(root: &Path) -> BTreeMap<String, Vec<String>> {
    let files: BTreeSet<String> = collect_files(root, &[".zig"]).into_iter().collect();
    let mut graph = BTreeMap::new();
    for rel in &files {
        let Some(src) = read_lossy(&root.join(rel)).map(|s| strip_c_comments(&s)) else {
            continue;
        };
        let mut deps = BTreeSet::new();
        let mut rest = src.as_str();
        while let Some(at) = rest.find("@import") {
            let after = rest[at + 7..]
                .trim_start()
                .trim_start_matches('(')
                .trim_start();
            if let Some(path) = one_string(after) {
                if path.ends_with(".zig") {
                    let base = norm_slash(&format!("{}/{}", parent(rel), path));
                    if files.contains(&base) && base != *rel {
                        deps.insert(base);
                    }
                }
            }
            rest = &rest[at + 7..];
        }
        if !deps.is_empty() {
            graph.insert(rel.clone(), deps.into_iter().collect());
        }
    }
    graph
}

fn ts_imports(root: &Path, exts: &[&str]) -> BTreeMap<String, Vec<String>> {
    let files: BTreeSet<String> = collect_files(root, exts).into_iter().collect();
    let mut graph = BTreeMap::new();
    for rel in &files {
        let Some(src) = read_lossy(&root.join(rel)).map(|s| strip_c_comments(&s)) else {
            continue;
        };
        let mut deps = BTreeSet::new();
        for path in ts_specifiers(&src) {
            if path.starts_with('.') {
                if let Some(hit) = resolve_ts(rel, &path, &files) {
                    if hit != *rel {
                        deps.insert(hit);
                    }
                }
            }
        }
        if !deps.is_empty() {
            graph.insert(rel.clone(), deps.into_iter().collect());
        }
    }
    graph
}

fn ts_specifiers(src: &str) -> Vec<String> {
    let mut out = Vec::new();
    for marker in [" from ", "import(", "require(", "import "] {
        let mut rest = src;
        while let Some(at) = rest.find(marker) {
            let after = rest[at + marker.len()..].trim_start();
            if let Some(path) = quote_either(after) {
                if path.starts_with('.') {
                    out.push(path.to_string());
                }
            }
            rest = &rest[at + marker.len()..];
        }
    }
    out
}

fn resolve_ts(importing: &str, import_path: &str, files: &BTreeSet<String>) -> Option<String> {
    let mut path = import_path.to_string();
    for ext in [".js", ".mjs", ".cjs"] {
        if let Some(stripped) = path.strip_suffix(ext) {
            path = stripped.to_string();
            break;
        }
    }
    let base = norm_slash(&format!("{}/{}", parent(importing), path));
    try_ts(&base, files)
}

fn try_ts(base: &str, files: &BTreeSet<String>) -> Option<String> {
    for ext in [".ts", ".tsx", ".js", ".jsx", ".mts", ".mjs"] {
        let candidate = format!("{base}{ext}");
        if files.contains(&candidate) {
            return Some(candidate);
        }
    }
    for ext in [".ts", ".tsx", ".js", ".jsx", ".mts", ".mjs"] {
        let candidate = format!("{base}/index{ext}");
        if files.contains(&candidate) {
            return Some(candidate);
        }
    }
    if files.contains(base) {
        Some(base.to_string())
    } else {
        None
    }
}

fn quote_either(text: &str) -> Option<&str> {
    let text = text.trim_start();
    let quote = text.chars().next()?;
    if quote != '"' && quote != '\'' {
        return None;
    }
    let body = &text[1..];
    Some(&body[..body.find(quote)?])
}

fn parent(path: &str) -> String {
    match path.rfind('/') {
        Some(i) => path[..i].to_string(),
        None => String::new(),
    }
}

#[cfg(test)]
mod python_tests {
    use super::*;

    fn project(tag: &str, files: &[(&str, &str)]) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("trammel-pyimp-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for (rel, text) in files {
            let path = dir.join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        dir
    }

    fn deps(graph: &BTreeMap<String, Vec<String>>, file: &str) -> Vec<String> {
        graph.get(file).cloned().unwrap_or_default()
    }

    #[test]
    fn statements_cover_relative_parenthesised_and_aliased_imports() {
        let src = "import os, a.b as c\nfrom . import x\nfrom ..pkg.m import (one,\n    two as t)\nfrom .n import *\nraise E from err\nfrom m import a; import z\n";
        let got: Vec<(bool, usize, String, Vec<String>)> = python_import_stmts(src)
            .into_iter()
            .map(|s| (s.from, s.level, s.module, s.names))
            .collect();
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        assert_eq!(
            got,
            vec![
                (false, 0, "os".into(), vec![]),
                (false, 0, "a.b".into(), vec![]),
                (true, 1, "".into(), s(&["x"])),
                (true, 2, "pkg.m".into(), s(&["one", "two"])),
                (true, 1, "n".into(), s(&["*"])),
                (true, 0, "m".into(), s(&["a"])),
                (false, 0, "z".into(), vec![]),
            ]
        );
    }

    #[test]
    fn relative_imports_submodules_and_package_reexports_resolve_to_the_defining_file() {
        let dir = project(
            "pkg",
            &[
                ("minisql/__init__.py", "from .engine import Connection\n"),
                ("minisql/errors.py", "class Error(Exception): pass\n"),
                (
                    "minisql/sql/__init__.py",
                    "from .parser import parse\nfrom .nodes import Select\n",
                ),
                ("minisql/sql/nodes.py", "class Select: pass\n"),
                (
                    "minisql/sql/parser.py",
                    "from . import nodes\nfrom ..errors import Error\ndef parse(): pass\n",
                ),
                (
                    "minisql/engine/__init__.py",
                    "from .connection import Connection\n",
                ),
                (
                    "minisql/engine/planner.py",
                    "from minisql.sql import nodes as n\nfrom minisql.sql import Select\n",
                ),
                (
                    "minisql/engine/executor.py",
                    "from .planner import plan\nfrom minisql.sql import parse\n",
                ),
                (
                    "minisql/engine/connection.py",
                    "from minisql import errors\nfrom .executor import run\n",
                ),
            ],
        );
        let graph = python_imports(&dir);
        assert_eq!(
            deps(&graph, "minisql/sql/parser.py"),
            vec!["minisql/errors.py", "minisql/sql/nodes.py"]
        );
        assert_eq!(
            deps(&graph, "minisql/engine/planner.py"),
            vec!["minisql/sql/nodes.py"],
            "a submodule and a name the package re-exports"
        );
        assert_eq!(
            deps(&graph, "minisql/engine/executor.py"),
            vec!["minisql/engine/planner.py", "minisql/sql/parser.py"]
        );
        assert_eq!(
            deps(&graph, "minisql/engine/connection.py"),
            vec!["minisql/engine/executor.py", "minisql/errors.py"]
        );
        assert_eq!(
            deps(&graph, "minisql/__init__.py"),
            vec!["minisql/engine/connection.py"],
            "re-exports follow a package of packages"
        );
        // Analyzed from inside the package, absolute imports still resolve.
        let inner = python_imports(&dir.join("minisql"));
        assert_eq!(
            deps(&inner, "engine/executor.py"),
            vec!["engine/planner.py", "sql/parser.py"]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_src_layout_resolves_without_the_src_prefix() {
        let dir = project(
            "src",
            &[
                ("src/app/__init__.py", ""),
                ("src/app/models.py", "class User: pass\n"),
                ("src/app/views.py", "from app.models import User\n"),
                ("tests/test_views.py", "import app.views\n"),
            ],
        );
        let graph = python_imports(&dir);
        assert_eq!(deps(&graph, "src/app/views.py"), vec!["src/app/models.py"]);
        assert_eq!(
            deps(&graph, "tests/test_views.py"),
            vec!["src/app/views.py"]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}

//! npm package layout and the release workflow that publishes it.

use std::fs;
use std::path::PathBuf;

use trammel::canon;
use trammel::json::{self, Value};

/// Every manifest must carry the crate version, so a bump only edits manifests.
const VERSION: &str = env!("CARGO_PKG_VERSION");
const PLATFORMS: &[&str] = &[
    "trammel-linux-x64",
    "trammel-linux-arm64",
    "trammel-darwin-x64",
    "trammel-darwin-arm64",
    "trammel-windows-x64",
    "trammel-windows-arm64",
];

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn read_json(path: PathBuf) -> Value {
    let text =
        fs::read_to_string(&path).unwrap_or_else(|err| panic!("read {}: {err}", path.display()));
    json::parse(&text).unwrap_or_else(|err| panic!("parse {}: {}", path.display(), err.message))
}

fn str_field(value: &Value, key: &str) -> String {
    canon::get(value, key)
        .and_then(canon::as_str)
        .unwrap_or("")
        .to_string()
}

#[test]
fn wrapper_name_commands_and_lookup() {
    let pkg = read_json(root().join("npm/trammel/package.json"));
    assert_eq!(str_field(&pkg, "name"), "@iron_adamant/trammel");
    assert_eq!(str_field(&pkg, "version"), VERSION);
    assert_eq!(str_field(&pkg, "mcpName"), "io.github.IronAdamant/trammel");
    let bin = canon::get(&pkg, "bin").unwrap();
    assert_eq!(str_field(bin, "trammel"), "bin/trammel.js");
    assert_eq!(str_field(bin, "trammel-mcp"), "bin/trammel-mcp.js");
    let deps = canon::get(&pkg, "optionalDependencies").unwrap();
    let Value::Object(pairs) = deps else {
        panic!("optionalDependencies");
    };
    assert_eq!(pairs.len(), PLATFORMS.len());
    for name in PLATFORMS {
        assert_eq!(str_field(deps, &format!("@iron_adamant/{name}")), VERSION);
    }
    for script in ["trammel.js", "trammel-mcp.js"] {
        let text = fs::read_to_string(root().join("npm/trammel/bin").join(script)).unwrap();
        for name in PLATFORMS {
            assert!(
                text.contains(&format!("@iron_adamant/{name}")),
                "{script} missing {name}"
            );
        }
    }
}

#[test]
fn platform_packages_are_scoped() {
    for name in PLATFORMS {
        let pkg = read_json(root().join("npm").join(name).join("package.json"));
        assert_eq!(str_field(&pkg, "name"), format!("@iron_adamant/{name}"));
        assert_eq!(str_field(&pkg, "version"), VERSION);
        let files = canon::get(&pkg, "files").and_then(canon::as_array).unwrap();
        let names: Vec<&str> = files.iter().filter_map(canon::as_str).collect();
        assert!(names.contains(&"trammel"), "{name}");
        assert!(names.contains(&"trammel-mcp"), "{name}");
    }
}

#[test]
fn publish_is_public_and_registry_id_matches() {
    let workflow = fs::read_to_string(root().join(".github/workflows/release.yml")).unwrap();
    let release = workflow
        .split("  github-release:")
        .nth(1)
        .unwrap()
        .split("  npm:")
        .next()
        .unwrap();
    let npm = workflow.split("  npm:").nth(1).unwrap();
    assert!(!release.contains("actions/checkout"));
    // A tag must match the manifests before anything is built or published.
    let version = workflow
        .split("  version:")
        .nth(1)
        .unwrap()
        .split("  build:")
        .next()
        .unwrap();
    assert!(
        version.contains("Cargo.toml")
            && version.contains("npm/*/package.json")
            && version.contains("server.json")
    );
    assert!(workflow
        .split("  build:")
        .nth(1)
        .unwrap()
        .contains("needs: version"));
    assert!(
        npm.contains("needs: [version, github-release]")
            && npm.contains("needs.version.result == 'success'")
    );
    assert!(
        npm.contains("inputs.tag || github.ref"),
        "npm must publish the tagged commit's package.json files"
    );
    // NPM_PUBLISH=false holds npm back on a tag push; a manual dispatch still publishes.
    assert!(npm.contains("vars.NPM_PUBLISH != 'false'"));
    assert!(npm.contains("github.event_name == 'workflow_dispatch' || (needs.github-release.result == 'success' && vars.NPM_PUBLISH != 'false')"));
    for line in release.lines() {
        let stripped = line.trim();
        if stripped.starts_with('#') || !stripped.contains("gh ") {
            continue;
        }
        assert!(stripped.contains("--repo \"$repo\""), "{stripped}");
    }
    assert!(npm.contains("scope: \"@iron_adamant\""));
    assert!(npm.contains("registry-url: https://registry.npmjs.org"));
    // Trusted publishing (OIDC). A token on this job overrides the id token and can fail with E404.
    assert!(
        npm.contains("id-token: write"),
        "npm job must request an OIDC id token"
    );
    assert!(
        npm.contains("npm install -g npm@^11.5.1"),
        "trusted publishing needs npm >= 11.5.1"
    );
    assert!(
        npm.contains("unset NODE_AUTH_TOKEN NPM_TOKEN"),
        "a leftover token must be cleared before publish"
    );
    assert!(
        npm.contains("/_authToken/d"),
        "setup-node's npmrc token must be removed"
    );
    assert!(
        npm.contains("repository.url=\"git+https://github.com/IronAdamant/Trammel.git\""),
        "provenance needs repository.url"
    );
    assert!(
        !workflow.contains("secrets.NPM_TOKEN"),
        "publish authenticates with OIDC, not NPM_TOKEN"
    );
    assert!(
        !workflow.contains("NODE_AUTH_TOKEN:"),
        "do not set NODE_AUTH_TOKEN; it overrides OIDC"
    );
    assert!(workflow.contains("workflow_dispatch:"));
    assert!(workflow.contains("required: true"));
    assert!(npm.contains("gh release download \"$tag\" --repo \"$GITHUB_REPOSITORY\""));
    assert!(npm.contains("sha256sum -c SHA256SUMS"));
    assert!(npm.contains("npm publish --access public --provenance \"$dir\""));
    assert!(!npm.contains("publish \"npm/"));
    assert!(!npm.contains("publish npm/"));
    // The function call publishes each platform dir before the wrapper.
    let platforms = npm.find("publish \"$dir\"").unwrap();
    let wrapper = npm.find("publish ./npm/trammel").unwrap();
    assert!(
        platforms < wrapper,
        "platform packages publish before the wrapper"
    );
    assert!(npm[..wrapper].contains("./npm/"));
    assert!(npm.contains("npm view \"${name}@${version}\""));
    let server = read_json(root().join("server.json"));
    assert_eq!(
        str_field(&server, "$schema"),
        "https://static.modelcontextprotocol.io/schemas/2025-12-11/server.schema.json"
    );
    assert_eq!(str_field(&server, "name"), "io.github.IronAdamant/trammel");
    assert_eq!(str_field(&server, "version"), VERSION);
    let description = str_field(&server, "description");
    assert!(
        !description.is_empty() && description.chars().count() <= 100,
        "{description}"
    );
    let packages = canon::get(&server, "packages")
        .and_then(canon::as_array)
        .unwrap();
    assert_eq!(packages.len(), 1);
    assert_eq!(str_field(&packages[0], "registryType"), "npm");
    assert_eq!(
        str_field(&packages[0], "identifier"),
        "@iron_adamant/trammel"
    );
    assert_eq!(str_field(&packages[0], "version"), VERSION);
    assert_eq!(str_field(&packages[0], "runtimeHint"), "npx");
    let transport = canon::get(&packages[0], "transport").unwrap();
    assert_eq!(str_field(transport, "type"), "stdio");
    let args = canon::get(&packages[0], "packageArguments")
        .and_then(canon::as_array)
        .unwrap();
    assert_eq!(str_field(&args[0], "type"), "positional");
    assert_eq!(str_field(&args[0], "value"), "mcp");
    let lock = fs::read_to_string(root().join("Cargo.lock")).unwrap();
    assert!(
        lock.contains(&format!("name = \"trammel\"\nversion = \"{VERSION}\"")),
        "Cargo.lock is not at {VERSION}"
    );
}

#[test]
fn install_scripts_follow_the_latest_release() {
    // A pinned default would need an edit on every release.
    for script in ["install.sh", "install.ps1"] {
        let text = fs::read_to_string(root().join(script)).unwrap();
        assert!(text.contains("releases/latest/download"), "{script}");
        assert!(
            text.contains("TRAMMEL_VERSION"),
            "{script} must still accept a pinned version"
        );
        assert!(!text.contains(VERSION), "{script} pins {VERSION}");
    }
}

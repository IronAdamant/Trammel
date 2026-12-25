const USAGE: &str = "Usage: trammel-mcp [--help|-h] [--version|-V]";

fn main() -> std::process::ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Some(unknown) = args
        .iter()
        .find(|a| !matches!(a.as_str(), "-h" | "--help" | "-V" | "--version"))
    {
        eprintln!("trammel-mcp: unknown argument {unknown:?}\n{USAGE}");
        return std::process::ExitCode::from(2);
    }
    if args.iter().any(|a| matches!(a.as_str(), "-h" | "--help")) {
        println!(
            "{USAGE}\n\nStdio JSON-RPC MCP server for Trammel (TRAMMEL_DB_PATH, TRAMMEL_MCP_SURFACE, TRAMMEL_TOOLS, TRAMMEL_DISABLE)."
        );
        return std::process::ExitCode::SUCCESS;
    }
    if args
        .iter()
        .any(|a| matches!(a.as_str(), "-V" | "--version"))
    {
        println!("trammel-mcp {}", trammel::VERSION);
        return std::process::ExitCode::SUCCESS;
    }
    let store = std::env::var("TRAMMEL_DB_PATH")
        .ok()
        .map(std::path::PathBuf::from);
    if let Err(err) = trammel::mcp::serve(store) {
        eprintln!("{err}");
        return std::process::ExitCode::from(1);
    }
    std::process::ExitCode::SUCCESS
}

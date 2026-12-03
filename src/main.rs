//! Pyxross Workshop — application entry point.
//!
//! Launches the GUI by default. Pass `--mcp` to run the stdio MCP server
//! (proxies to a running GUI instance if available, or runs headless when no
//! GUI is running or `--headless` is passed).

#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let is_mcp = args.iter().any(|a| a == "--mcp");
    if is_mcp {
        let force_headless = args.iter().any(|a| a == "--headless");
        let override_port = args
            .windows(2)
            .find(|w| w[0] == "--port")
            .and_then(|w| w[1].parse::<u16>().ok());
        pyxross::mcp::stdio::run_stdio_mcp(force_headless, override_port);
        return;
    }

    pyxross::ui::run();
}

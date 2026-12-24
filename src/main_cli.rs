//! ttlcd-cli: the same program as ttlcd, linked as a Windows console program for command-line use.

/// ttlcd-cli never opens the editor: with no command it prints the help, and --headless has no tray.
const CLI: bool = true;

include!("main.rs");

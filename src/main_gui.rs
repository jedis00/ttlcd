#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]
//! ttlcd — lightweight replacement for Thermaltake "TT LCD Screen" (Linux + Windows).
//! The program itself is in main.rs, shared with ttlcd-cli.

/// ttlcd opens the editor when no command is given.
const CLI: bool = false;

include!("main.rs");

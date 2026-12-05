//! Windows screensaver command-line routing.
//!
//! Windows invokes `.scr` files with a handful of loosely specified flags:
//!
//! | Invocation              | Meaning                                         |
//! |-------------------------|-------------------------------------------------|
//! | `/s`, `/S`, `-s`        | run the screensaver full screen                 |
//! | *(no arguments)*        | run the screensaver (PhotoPile's chosen default)|
//! | `/c`, `/c:1234`, `/c 1234` | open the configuration dialog (optional parent HWND) |
//! | `/p 1234`, `/p:1234`    | render a preview inside the given parent HWND   |
//!
//! Flags are case-insensitive and may use `/` or `-`. Unknown flags fall back to
//! the screensaver so a mistyped shortcut never leaves the user staring at nothing.

/// What the process was asked to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Full-screen screensaver on every monitor.
    Screensaver,
    /// Settings window. Windows may pass the HWND of the dialog that launched us.
    Configure { parent: Option<isize> },
    /// Mini preview embedded in the Screen Saver Settings dialog.
    Preview { parent: isize },
}

/// Parse the process arguments (excluding `argv[0]`).
pub fn parse_args<I, S>(args: I) -> Mode
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let args: Vec<String> = args.into_iter().map(|s| s.as_ref().trim().to_string()).collect();
    let Some(first) = args.first() else {
        return Mode::Screensaver;
    };

    let flag = first.trim_start_matches(['/', '-']).to_ascii_lowercase();
    // Split "/c:1234" style into ("c", Some("1234")).
    let (name, inline_value) = match flag.split_once(':') {
        Some((n, v)) => (n.to_string(), Some(v.to_string())),
        None => (flag.clone(), None),
    };
    // `/p1234` (no separator) is also seen in the wild.
    let (name, inline_value) = if inline_value.is_none() && name.len() > 1 && name.as_bytes()[1].is_ascii_digit() {
        (name[..1].to_string(), Some(name[1..].to_string()))
    } else {
        (name, inline_value)
    };

    let value = inline_value.or_else(|| args.get(1).cloned());
    let hwnd = value.as_deref().and_then(parse_hwnd);

    match name.as_str() {
        "s" => Mode::Screensaver,
        "c" => Mode::Configure { parent: hwnd },
        "p" | "l" => match hwnd {
            Some(parent) => Mode::Preview { parent },
            // A preview without a parent window is meaningless: show settings instead.
            None => Mode::Configure { parent: None },
        },
        _ => Mode::Screensaver,
    }
}

/// HWNDs arrive as unsigned decimal numbers; accept hex too, for manual testing.
fn parse_hwnd(s: &str) -> Option<isize> {
    let s = s.trim();
    let v = if let Some(hex) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        u64::from_str_radix(hex, 16).ok()?
    } else {
        s.parse::<u64>().ok()?
    };
    (v != 0).then_some(v as isize)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_args_runs_saver() {
        assert_eq!(parse_args(Vec::<String>::new()), Mode::Screensaver);
    }

    #[test]
    fn saver_flags() {
        for a in ["/s", "/S", "-s", "/s:0"] {
            assert_eq!(parse_args([a]), Mode::Screensaver, "{a}");
        }
    }

    #[test]
    fn configure_flags() {
        assert_eq!(parse_args(["/c"]), Mode::Configure { parent: None });
        assert_eq!(parse_args(["/C:132456"]), Mode::Configure { parent: Some(132456) });
        assert_eq!(parse_args(["/c", "77"]), Mode::Configure { parent: Some(77) });
    }

    #[test]
    fn preview_flags() {
        assert_eq!(parse_args(["/p", "5309"]), Mode::Preview { parent: 5309 });
        assert_eq!(parse_args(["/P:5309"]), Mode::Preview { parent: 5309 });
        assert_eq!(parse_args(["/p5309"]), Mode::Preview { parent: 5309 });
        assert_eq!(parse_args(["/p", "0x1F"]), Mode::Preview { parent: 31 });
        assert_eq!(parse_args(["/p"]), Mode::Configure { parent: None });
    }

    #[test]
    fn unknown_flag_falls_back_to_saver() {
        assert_eq!(parse_args(["/x"]), Mode::Screensaver);
    }
}

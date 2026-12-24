/// The server lists the CLIs a user is logged in from by this value. The host
/// name would tell machines apart better, but it often contains the user's real
/// name, so it is deliberately not sent.
pub fn user_agent() -> String {
    format_user_agent(
        env!("CARGO_PKG_VERSION"),
        &os_label(),
        std::env::consts::ARCH,
    )
}

fn format_user_agent(version: &str, os: &str, arch: &str) -> String {
    format!("lt/{version} ({os}; {arch})")
}

#[cfg(target_os = "macos")]
fn os_label() -> String {
    macos_label(macos_product_version().as_deref())
}

/// Not `sw_vers` or `/usr/bin/sysctl`: a child process on every run would cost a
/// fork and need its own timeout.
#[cfg(target_os = "macos")]
fn macos_product_version() -> Option<String> {
    let mut buf = [0u8; 32];
    let mut len = buf.len();
    // SAFETY: the name is NUL-terminated, `len` holds the size of the writable
    // `buf`, and a null new value with length 0 makes this a read.
    let status = unsafe {
        libc::sysctlbyname(
            c"kern.osproductversion".as_ptr(),
            buf.as_mut_ptr().cast(),
            &mut len,
            std::ptr::null_mut(),
            0,
        )
    };
    if status != 0 {
        return None;
    }
    let value = buf.get(..len)?.split(|b| *b == 0).next()?;
    String::from_utf8(value.to_vec()).ok()
}

#[cfg(target_os = "linux")]
fn os_label() -> String {
    linux_label(read_os_release().as_deref())
}

#[cfg(target_os = "linux")]
fn read_os_release() -> Option<String> {
    use std::io::Read;

    const MAX_BYTES: u64 = 64 * 1024;
    ["/etc/os-release", "/usr/lib/os-release"]
        .iter()
        .find_map(|path| {
            let mut text = String::new();
            std::fs::File::open(path)
                .ok()?
                .take(MAX_BYTES)
                .read_to_string(&mut text)
                .ok()?;
            Some(text)
        })
}

#[cfg(any(target_os = "macos", test))]
fn macos_label(raw_version: Option<&str>) -> String {
    const MAX_LEN: usize = 32;
    match raw_version {
        Some(version)
            if !version.is_empty()
                && version.len() <= MAX_LEN
                && version.bytes().all(|b| b.is_ascii_digit() || b == b'.') =>
        {
            format!("macOS {version}")
        }
        _ => "macOS".to_owned(),
    }
}

#[cfg(any(target_os = "linux", test))]
fn linux_label(os_release: Option<&str>) -> String {
    os_release
        .and_then(pretty_name)
        .map(|name| sanitize_os_name(&name))
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "Linux".to_owned())
}

#[cfg(any(target_os = "linux", test))]
fn pretty_name(os_release: &str) -> Option<String> {
    let value = os_release
        .lines()
        .find_map(|line| line.strip_prefix("PRETTY_NAME="))?
        .trim();
    let quoted_by = |quote: char| value.strip_prefix(quote)?.strip_suffix(quote);
    if let Some(inner) = quoted_by('"') {
        return Some(unescape(inner));
    }
    Some(quoted_by('\'').unwrap_or(value).to_owned())
}

#[cfg(any(target_os = "linux", test))]
fn unescape(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            out.extend(chars.next());
        } else {
            out.push(c);
        }
    }
    out
}

/// Parentheses and `;` are valid in a header value, but they delimit the
/// User-Agent comment this name is placed in, so they are dropped as well.
#[cfg(any(target_os = "linux", test))]
fn sanitize_os_name(name: &str) -> String {
    const MAX_LEN: usize = 64;
    let kept: String = name
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || " ._/+-:,".contains(*c))
        .collect();
    let mut name = kept.split_whitespace().collect::<Vec<_>>().join(" ");
    name.truncate(MAX_LEN);
    name.trim_end().to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn linux_named(value: &str) -> String {
        linux_label(Some(&format!("PRETTY_NAME={value}\n")))
    }

    #[test]
    fn the_user_agent_names_the_version_the_os_and_the_architecture() {
        assert_eq!(
            format_user_agent("0.2.1", "macOS 27.2.1", "aarch64"),
            "lt/0.2.1 (macOS 27.2.1; aarch64)"
        );
    }

    #[test]
    fn macos_is_named_with_its_product_version() {
        assert_eq!(macos_label(Some("27.2.1")), "macOS 27.2.1");
    }

    #[test]
    fn macos_without_a_readable_version_is_named_by_kind_only() {
        let overlong = "1".repeat(33);
        for raw in [None, Some(""), Some("27.2.1 (beta)"), Some(&overlong)] {
            assert_eq!(macos_label(raw), "macOS", "{raw:?}");
        }
    }

    #[test]
    fn linux_is_named_by_the_pretty_name_of_os_release() {
        for value in [
            "\"Ubuntu 24.04.1 LTS\"",
            "'Ubuntu 24.04.1 LTS'",
            "Ubuntu 24.04.1 LTS",
            r#""Ubuntu\ 24.04.1 LTS""#,
        ] {
            let os_release = format!("NAME=\"Ubuntu\"\nPRETTY_NAME={value}\nID=ubuntu\n");
            assert_eq!(
                linux_label(Some(&os_release)),
                "Ubuntu 24.04.1 LTS",
                "{value}"
            );
        }
    }

    #[test]
    fn linux_without_os_release_or_pretty_name_is_named_by_kind_only() {
        for os_release in [
            None,
            Some(""),
            Some("NAME=\"Ubuntu\"\nID=ubuntu\n"),
            Some("PRETTY_NAME=\"\"\n"),
        ] {
            assert_eq!(linux_label(os_release), "Linux", "{os_release:?}");
        }
    }

    #[test]
    fn characters_that_would_break_the_header_or_its_comment_are_removed_from_the_os_name() {
        assert_eq!(
            linux_named("\"Debian GNU/Linux 12 (bookworm)\""),
            "Debian GNU/Linux 12 bookworm"
        );
        assert_eq!(
            linux_named("\"Foo; \u{1b}日本 Linux\u{7f} 1\""),
            "Foo Linux 1"
        );
        assert_eq!(linux_named("\"(日本;)\""), "Linux");
    }

    #[test]
    fn an_overlong_os_name_is_cut_to_64_characters() {
        assert_eq!(linux_named(&"a".repeat(65)), "a".repeat(64));
        let space_at_the_cut = format!("{} b", "a".repeat(63));
        assert_eq!(linux_named(&space_at_the_cut), "a".repeat(63));
    }

    #[test]
    fn the_user_agent_of_this_build_is_a_printable_ascii_header_value() {
        let value = user_agent();
        assert!(
            value.starts_with(concat!("lt/", env!("CARGO_PKG_VERSION"), " (")),
            "{value}"
        );
        assert!(
            value.ends_with(&format!("; {})", std::env::consts::ARCH)),
            "{value}"
        );
        assert!(value.bytes().all(|b| (0x20..=0x7e).contains(&b)), "{value}");
    }
}

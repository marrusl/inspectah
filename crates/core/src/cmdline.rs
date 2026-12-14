//! Kernel command line parsing, as the kernel reads `/proc/cmdline`.
//!
//! The SELinux inspector reads the boot mode from it, and the renderer
//! reads the arguments it carries into the image, so both share one
//! parser.

use std::ops::Range;

/// One argument of a kernel command line, read the way the kernel's
/// parameter parser reads it (`next_arg` in the kernel's
/// `lib/cmdline.c`).
///
/// An argument ends at whitespace outside double quotes. A double quote
/// opening the whole argument (`"name=a b"`) and one opening the value
/// (`name="a b"`) are both quoting: neither is part of the name or the
/// value, and one closing quote at the argument's end is dropped with
/// them. The name runs to the first `=`; the value is everything after
/// it. Every span points into the command line the argument was parsed
/// from, so a caller can replace exactly the value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KernelArg<'a> {
    cmdline: &'a str,
    raw: Range<usize>,
    name: Range<usize>,
    value: Option<Range<usize>>,
}

impl<'a> KernelArg<'a> {
    /// The argument as written, quotes included.
    pub fn raw(&self) -> &'a str {
        &self.cmdline[self.raw.clone()]
    }

    /// Where [`Self::raw`] sits in the command line.
    pub fn raw_span(&self) -> Range<usize> {
        self.raw.clone()
    }

    /// The parameter name the kernel reads.
    pub fn name(&self) -> &'a str {
        &self.cmdline[self.name.clone()]
    }

    /// Where [`Self::name`] sits in the command line.
    pub fn name_span(&self) -> Range<usize> {
        self.name.clone()
    }

    /// The value the kernel reads, or `None` for an argument with no `=`.
    pub fn value(&self) -> Option<&'a str> {
        self.value.clone().map(|v| &self.cmdline[v])
    }

    /// Where [`Self::value`] sits in the command line.
    pub fn value_span(&self) -> Option<Range<usize>> {
        self.value.clone()
    }
}

/// The ASCII whitespace the kernel's `isspace` counts, which ends an
/// unquoted argument. Unlike `u8::is_ascii_whitespace` it includes the
/// vertical tab. The kernel also counts one non-ASCII byte
/// (Latin-1 no-break space), which the renderer's `operator_kargs` refuses
/// instead.
fn is_kernel_space(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\n' | b'\x0b' | b'\x0c' | b'\r')
}

/// The kernel's parameter name comparison (`parameq`): `-` and `_` are
/// the same character.
pub fn kernel_name_eq(a: &str, b: &str) -> bool {
    let norm = |c: u8| if c == b'-' { b'_' } else { c };
    a.len() == b.len() && a.bytes().zip(b.bytes()).all(|(x, y)| norm(x) == norm(y))
}

/// Splits a kernel command line into its arguments the way the kernel's
/// `next_arg` does. Quotes and whitespace are ASCII, so every span is on
/// a character boundary.
pub fn kernel_args(cmdline: &str) -> Vec<KernelArg<'_>> {
    let bytes = cmdline.as_bytes();
    let mut args = Vec::new();
    let mut pos = 0;
    loop {
        while pos < bytes.len() && is_kernel_space(bytes[pos]) {
            pos += 1;
        }
        if pos == bytes.len() {
            return args;
        }
        let start = pos;
        let quoted = bytes[pos] == b'"';
        let body = if quoted { pos + 1 } else { pos };
        let mut in_quote = quoted;
        // The kernel takes the first `=` past the argument's first
        // character, quoted or not.
        let mut equals = None;
        let mut end = body;
        while end < bytes.len() && (in_quote || !is_kernel_space(bytes[end])) {
            if equals.is_none() && end != body && bytes[end] == b'=' {
                equals = Some(end);
            }
            if bytes[end] == b'"' {
                in_quote = !in_quote;
            }
            end += 1;
        }
        let closing_quote = end > body && bytes[end - 1] == b'"';
        let (name, value) = match equals {
            None => {
                let name_end = if quoted && closing_quote {
                    end - 1
                } else {
                    end
                };
                (body..name_end, None)
            }
            Some(eq) => {
                let mut value_start = eq + 1;
                let value_quoted = value_start < end && bytes[value_start] == b'"';
                if value_quoted {
                    value_start += 1;
                }
                let value_end = if (value_quoted || quoted) && closing_quote {
                    (end - 1).max(value_start)
                } else {
                    end
                };
                (body..eq, Some(value_start..value_end))
            }
        };
        args.push(KernelArg {
            cmdline,
            raw: start..end,
            name,
            value,
        });
        pos = end;
    }
}

/// The byte the kernel's `isspace` also counts as whitespace (Latin-1
/// no-break space). In UTF-8 it is a continuation byte (`à` is `C3 A0`),
/// so the kernel splits an argument holding one inside a character, where
/// [`kernel_args`] cannot.
pub const KERNEL_LATIN1_SPACE: u8 = 0xa0;

/// An argument that ends a line for [`reads_back_as`]: any plain word.
const NEXT_ARG_PROBE: &str = "next";

/// How a line that puts other arguments after it writes the argument
/// `name` with `value` (`None` for a bare flag): `name` for a bare flag,
/// else `name=value` when that reads back as itself beside another
/// argument, else `name="value"`. `None` when neither does: a value with
/// an odd number of `"` keeps the quote open to the end of any line, so
/// it would take every argument after it into its value
/// (`unwritable_kernel_argument`).
pub fn canonical_spelling(name: &str, value: Option<&str>) -> Option<String> {
    let candidates = match value {
        None => vec![name.to_string()],
        Some(value) => vec![format!("{name}={value}"), format!("{name}=\"{value}\"")],
    };
    candidates
        .into_iter()
        .find(|text| reads_back_as(text, name, value))
}

/// Whether the kernel reads `text`, followed by another argument, as one
/// argument named `name` with `value`, and then that other argument.
pub fn reads_back_as(text: &str, name: &str, value: Option<&str>) -> bool {
    let line = format!("{text} {NEXT_ARG_PROBE}");
    matches!(
        kernel_args(&line).as_slice(),
        [only, next] if only.name() == name
            && only.value() == value
            && next.raw() == NEXT_ARG_PROBE
    )
}

/// The switch the last `name=` on `cmdline` sets, read as the kernel's
/// `__setup` handler for `selinux=` reads it: the value is an unsigned
/// number (`kstrtoul` with base 0, so `0x` hexadecimal and leading-zero
/// octal too), and nonzero is on. An argument whose value is not a number,
/// or that has no `=`, leaves the switch as it was, and each later
/// argument replaces the one before. `None` when no argument set it.
///
/// Not for `enforcing=`: the kernel reads it this way too, but the mode
/// a host boots with is the one the policy loader then sets, which
/// [`policy_loader_enforcing`] reads.
pub fn last_kernel_switch(cmdline: &str, name: &str) -> Option<bool> {
    kernel_args(cmdline)
        .iter()
        .rev()
        .filter(|arg| kernel_name_eq(arg.name(), name))
        .find_map(|arg| kernel_ulong(arg.value()?))
        .map(|n| n != 0)
}

/// The `enforcing=` the SELinux policy loader applies at boot on RHEL 9,
/// read from `cmdline` as libselinux 3.6's `selinux_init_load_policy`
/// reads `/proc/cmdline` (`load_policy.c`, read from source). systemd
/// loads the policy through that function, which then sets the mode with
/// `security_setenforce`, so its reading, not the kernel's, decides.
///
/// RHEL 10.2 ships libselinux 3.10, and its reader was not traced. A
/// real-host run (2026-12-07) measured it taking the last of duplicate
/// `enforcing=` and reading the value text with `atoi`: an escaped
/// `enforcing=\"1\"` booted permissive.
///
/// It takes the **first** `enforcing=` in the text (`strstr`), not the
/// last argument: `enforcing=0 enforcing=1` boots permissive. That match
/// counts only at the start of the line or after a blank; any other, such
/// as `xenforcing=1` or a quoted `"enforcing=0"`, ends the search with no
/// value. The value is read with `atoi`: leading blanks, an optional sign
/// and decimal digits, so a value with no digits is `0`. A negative value
/// leaves the mode to the config, zero is permissive and any other value
/// enforcing. `None` when no `enforcing=` counts.
///
/// One divergence: glibc's `atoi` truncates a value past `i32` to its low
/// bits, which this reading does not model; it reads such a value as on.
///
/// First-wins was measured on RHEL 9.8; RHEL 10.2 booted the last
/// `enforcing=` instead (real-host runs, 2026-12-06 and 2026-12-07).
/// [`boot_enforcing`] therefore reads no value at all when the arguments
/// disagree.
pub fn policy_loader_enforcing(cmdline: &str) -> Option<bool> {
    loader_enforcing_at(cmdline, cmdline.find(ENFORCING_KEY)?)
}

/// The mode the policy loader reads from the `enforcing=` that starts at
/// byte `at` of `cmdline`: `None` unless it starts the line or follows a
/// blank, otherwise `atoi` of the text after the `=`, quotes and all.
fn loader_enforcing_at(cmdline: &str, at: usize) -> Option<bool> {
    let preceded_by_blank = cmdline[..at].bytes().last().is_none_or(is_kernel_space);
    if !preceded_by_blank {
        return None;
    }
    c_atoi_sign(&cmdline[at + ENFORCING_KEY.len()..]).enforcing()
}

/// The `enforcing=` key, as both readers look for it.
const ENFORCING_KEY: &str = "enforcing=";

/// What a kernel command line's `enforcing=` arguments say about the mode
/// a host boots with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BootEnforcing {
    /// The mode every `enforcing=` reads as, which is also what
    /// [`policy_loader_enforcing`] reads; `None` when there is none.
    Read(Option<bool>),
    /// More than one `enforcing=`, read differently. RHEL 9 boots the
    /// first and RHEL 10 the last, so the line decides nothing the scan
    /// can rely on.
    Conflicting,
}

/// The `enforcing=` the host boots with, or [`BootEnforcing::Conflicting`]
/// when two `enforcing=` read as different values.
///
/// The `enforcing=` counted are each argument of that name, split as the
/// kernel splits them, and the policy loader's own first match, which can
/// sit inside another argument's quotes. Each is read with the loader's
/// rules ([`policy_loader_enforcing`]) at its own place in the text, so
/// agreement and the mode returned come from one reading:
/// `enforcing="1"` reads as `0`, since a quote is not a digit, and
/// `enforcing= 1` as `1`, since `atoi` skips the blank. Repeats of one
/// value, such as `enforcing=0 enforcing=00`, are not a conflict.
pub fn boot_enforcing(cmdline: &str) -> BootEnforcing {
    let key = &ENFORCING_KEY[..ENFORCING_KEY.len() - 1];
    let kernel_starts = kernel_args(cmdline)
        .into_iter()
        .filter(|arg| kernel_name_eq(arg.name(), key) && arg.value().is_some())
        .map(|arg| arg.name_span().start);
    let readings: Vec<Option<bool>> = cmdline
        .find(ENFORCING_KEY)
        .into_iter()
        .chain(kernel_starts)
        .map(|at| loader_enforcing_at(cmdline, at))
        .collect();
    match readings.split_first() {
        None => BootEnforcing::Read(None),
        Some((first, rest)) if rest.iter().all(|reading| reading == first) => {
            BootEnforcing::Read(*first)
        }
        Some(_) => BootEnforcing::Conflicting,
    }
}

/// The sign of a number C's `atoi` reads.
enum Sign {
    Negative,
    Zero,
    Positive,
}

impl Sign {
    /// The mode the policy loader sets for an `enforcing=` of this sign:
    /// a negative value leaves it to the config, zero is permissive and
    /// any other value enforcing.
    fn enforcing(self) -> Option<bool> {
        match self {
            Self::Negative => None,
            Self::Zero => Some(false),
            Self::Positive => Some(true),
        }
    }
}

/// The sign of what C's `atoi` reads from the start of `text`: leading
/// blanks (C's `isspace`, the same set as the kernel's), an optional `+`
/// or `-`, then decimal digits up to the first non-digit. No digits reads
/// as zero.
fn c_atoi_sign(text: &str) -> Sign {
    let text = text.trim_start_matches(|c: char| c.is_ascii() && is_kernel_space(c as u8));
    let (negative, rest) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text.strip_prefix('+').unwrap_or(text)),
    };
    let nonzero = rest
        .bytes()
        .take_while(u8::is_ascii_digit)
        .any(|d| d != b'0');
    match (nonzero, negative) {
        (false, _) => Sign::Zero,
        (true, true) => Sign::Negative,
        (true, false) => Sign::Positive,
    }
}

/// `value` as the kernel's `kstrtoul(value, 0, ..)` reads it: an optional
/// `+`, then `0x` and hexadecimal digits, `0` and octal digits, or decimal
/// digits, and nothing else.
fn kernel_ulong(value: &str) -> Option<u64> {
    let value = value.strip_prefix('+').unwrap_or(value);
    let (digits, radix) = if let Some(hex) = value
        .strip_prefix("0x")
        .or_else(|| value.strip_prefix("0X"))
    {
        (hex, 16)
    } else if value.len() > 1
        && let Some(octal) = value.strip_prefix('0')
    {
        (octal, 8)
    } else {
        (value, 10)
    };
    if digits.is_empty() || !digits.chars().all(|c| c.is_digit(radix)) {
        return None;
    }
    u64::from_str_radix(digits, radix).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Each argument's raw text, name and value, as the kernel's
    /// `next_arg` reads them.
    #[test]
    fn kernel_args_read_name_and_value_like_next_arg() {
        type Case<'a> = (&'a str, &'a [(&'a str, &'a str, Option<&'a str>)]);
        let cases: &[Case] = &[
            ("nosmt", &[("nosmt", "nosmt", None)]),
            ("a=b=c", &[("a=b=c", "a", Some("b=c"))]),
            ("a=", &[("a=", "a", Some(""))]),
            ("=a=b", &[("=a=b", "=a", Some("b"))]),
            ("\"quiet\"", &[("\"quiet\"", "quiet", None)]),
            ("\"quiet", &[("\"quiet", "quiet", None)]),
            ("\"", &[("\"", "", None)]),
            (
                "ro \"root=UUID=old-host\" nosmt=force",
                &[
                    ("ro", "ro", None),
                    ("\"root=UUID=old-host\"", "root", Some("UUID=old-host")),
                    ("nosmt=force", "nosmt", Some("force")),
                ],
            ),
            (
                "\"rd.iscsi.password=alpha bravo\"",
                &[(
                    "\"rd.iscsi.password=alpha bravo\"",
                    "rd.iscsi.password",
                    Some("alpha bravo"),
                )],
            ),
            (
                "rd.iscsi.password=\"alpha bravo\"",
                &[(
                    "rd.iscsi.password=\"alpha bravo\"",
                    "rd.iscsi.password",
                    Some("alpha bravo"),
                )],
            ),
            ("x=\"", &[("x=\"", "x", Some(""))]),
            ("\"x=\"", &[("\"x=\"", "x", Some(""))]),
            ("\"a=\"b\"\"", &[("\"a=\"b\"\"", "a", Some("b\""))]),
            ("\"a b\"=c", &[("\"a b\"=c", "a b\"", Some("c"))]),
            (
                "x=\"a b\"c d",
                &[("x=\"a b\"c", "x", Some("a b\"c")), ("d", "d", None)],
            ),
        ];
        for (cmdline, want) in cases {
            let got: Vec<(&str, &str, Option<&str>)> = kernel_args(cmdline)
                .iter()
                .map(|a| (a.raw(), a.name(), a.value()))
                .collect();
            assert_eq!(got, *want, "{cmdline:?}");
        }
    }

    /// Which duplicate wins: the last `selinux=` the kernel reads as a
    /// number, and the first `enforcing=` in the text, read as the policy
    /// loader reads it.
    #[test]
    fn selinux_last_wins_enforcing_first_wins() {
        // `selinux=`, through the kernel: the last readable one decides,
        // and one it cannot read changes nothing.
        let selinux: &[(&str, Option<bool>)] = &[
            ("selinux=0 selinux=1", Some(true)),
            ("selinux=1 selinux=0", Some(false)),
            ("ro quiet", None),
            ("selinux", None),
            ("selinux=0 selinux=bogus", Some(false)),
            ("selinux=0 selinux=", Some(false)),
            ("\"selinux=0\"", Some(false)),
            ("selinux=0x0 selinux=+1", Some(true)),
            ("selinux=1 selinux=0x0", Some(false)),
            ("selinux=1 selinux=00", Some(false)),
            ("selinux=1 selinux=09", Some(true)),
            ("selinux=0 xselinux=1", Some(false)),
            ("selinux=2", Some(true)),
            ("enforcing=0", None),
        ];
        for (cmdline, want) in selinux {
            assert_eq!(last_kernel_switch(cmdline, "selinux"), *want, "{cmdline:?}");
        }

        // `enforcing=`, through libselinux's policy loader: the first one
        // in the text decides, read with `atoi`.
        let enforcing: &[(&str, Option<bool>)] = &[
            ("enforcing=0 enforcing=1", Some(false)),
            ("enforcing=1 enforcing=0", Some(true)),
            ("ro enforcing=0", Some(false)),
            ("ro\tenforcing=1", Some(true)),
            ("ro quiet", None),
            ("enforcing", None),
            ("selinux=0", None),
            // atoi: no digits is zero, decimal only, a sign, leading blanks.
            ("enforcing=bogus enforcing=1", Some(false)),
            ("enforcing=", Some(false)),
            ("enforcing=0x1", Some(false)),
            ("enforcing=09", Some(true)),
            ("enforcing=00", Some(false)),
            ("enforcing=+1", Some(true)),
            ("enforcing=1abc", Some(true)),
            ("enforcing= 1", Some(true)),
            // A negative value leaves the mode to the config.
            ("enforcing=-1", None),
            ("enforcing=-0", Some(false)),
            // The first match counts only after a blank or at the start,
            // and a match that does not count ends the search.
            ("xenforcing=1 enforcing=0", None),
            ("\"enforcing=0\"", None),
            ("rd.x=\"a enforcing=1\" enforcing=0", Some(true)),
        ];
        for (cmdline, want) in enforcing {
            assert_eq!(policy_loader_enforcing(cmdline), *want, "{cmdline:?}");
        }
    }

    /// `enforcing=` arguments that disagree read as a conflict, whatever
    /// their order; one argument, or repeats of one value, read as the
    /// policy loader reads them.
    #[test]
    fn conflicting_enforcing_reads_no_value() {
        use BootEnforcing::{Conflicting, Read};
        let cases: &[(&str, BootEnforcing)] = &[
            ("enforcing=0 enforcing=1", Conflicting),
            ("enforcing=1 enforcing=0", Conflicting),
            ("ro enforcing=1 quiet enforcing=0", Conflicting),
            ("enforcing=-1 enforcing=1", Conflicting),
            ("enforcing=bogus enforcing=1", Conflicting),
            // Each value is read as the loader reads it, from the text
            // after `enforcing=`: a quote is not a digit, and `atoi` skips
            // the blank the kernel splits on.
            ("enforcing=\"1\" enforcing=1", Conflicting),
            ("enforcing= 1 enforcing=0", Conflicting),
            ("enforcing= 1 enforcing=1", Read(Some(true))),
            ("enforcing=\"0\" enforcing=0", Read(Some(false))),
            // A whole quoted argument is one the loader cannot read.
            ("\"enforcing=1\" enforcing=1", Conflicting),
            ("\"enforcing=0\"", Read(None)),
            // The loader's first match counts even where the kernel sees
            // no `enforcing=` argument.
            ("xenforcing=1 enforcing=0", Conflicting),
            ("rd.x=\"a enforcing=1\" enforcing=0", Conflicting),
            ("rd.x=\"a enforcing=1\"", Read(Some(true))),
            ("xenforcing=1", Read(None)),
            ("enforcing=0", Read(Some(false))),
            ("enforcing=1", Read(Some(true))),
            ("enforcing=0 enforcing=0", Read(Some(false))),
            ("enforcing=1 enforcing=01", Read(Some(true))),
            ("enforcing enforcing=1", Read(Some(true))),
            ("ro quiet", Read(None)),
        ];
        for (cmdline, want) in cases {
            assert_eq!(boot_enforcing(cmdline), *want, "{cmdline:?}");
        }
    }

    /// Each canonical spelling, followed by another word, reads back as
    /// the same name and value; a value with an odd number of `"` has no
    /// spelling.
    #[test]
    fn canonical_spelling_table() {
        let cases: &[(&str, Option<&str>, Option<&str>)] = &[
            ("nosmt", None, Some("nosmt")),
            ("nosmt", Some(""), Some("nosmt=")),
            ("hugepages", Some("1024"), Some("hugepages=1024")),
            (
                "dyndbg",
                Some("file x.c +p"),
                Some("dyndbg=\"file x.c +p\""),
            ),
            ("audit", Some("1"), Some("audit=1")),
            ("opt", Some("a\"b"), None),
        ];
        for (name, value, want) in cases {
            let got = canonical_spelling(name, *value);
            assert_eq!(got.as_deref(), *want, "{name} {value:?}");
            if let Some(text) = got {
                let line = format!("{text} next");
                let args = kernel_args(&line);
                assert_eq!(args.len(), 2, "{line:?}");
                assert_eq!(args[0].name(), *name, "{line:?}");
                assert_eq!(args[0].value(), *value, "{line:?}");
                assert_eq!(args[1].raw(), "next", "{line:?}");
            }
        }
    }
}

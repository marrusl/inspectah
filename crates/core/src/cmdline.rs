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

/// The switch the last `name=` on `cmdline` sets, read as the kernel's
/// `__setup` handlers for `selinux=` and `enforcing=` read it: the value
/// is an unsigned number (`kstrtoul` with base 0, so `0x` hexadecimal and
/// leading-zero octal too), and nonzero is on. An argument whose value is
/// not a number, or that has no `=`, leaves the switch as it was, and each
/// later argument replaces the one before. `None` when no argument set it.
pub fn last_kernel_switch(cmdline: &str, name: &str) -> Option<bool> {
    kernel_args(cmdline)
        .iter()
        .rev()
        .filter(|arg| kernel_name_eq(arg.name(), name))
        .find_map(|arg| kernel_ulong(arg.value()?))
        .map(|n| n != 0)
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

    /// The last `selinux=` or `enforcing=` that the kernel reads as a
    /// number decides; one it cannot read changes nothing.
    #[test]
    fn last_kernel_arg_wins() {
        let cases: &[(&str, &str, Option<bool>)] = &[
            ("enforcing=0 enforcing=1", "enforcing", Some(true)),
            ("enforcing=1 enforcing=0", "enforcing", Some(false)),
            ("ro quiet", "enforcing", None),
            ("enforcing", "enforcing", None),
            ("enforcing=0 enforcing=bogus", "enforcing", Some(false)),
            ("enforcing=0 enforcing=", "enforcing", Some(false)),
            ("\"enforcing=0\"", "enforcing", Some(false)),
            ("enforcing=0x0 enforcing=+1", "enforcing", Some(true)),
            ("enforcing=1 enforcing=0x0", "enforcing", Some(false)),
            ("enforcing=1 enforcing=00", "enforcing", Some(false)),
            ("enforcing=1 enforcing=09", "enforcing", Some(true)),
            ("selinux=0", "selinux", Some(false)),
            ("selinux=0 xselinux=1", "selinux", Some(false)),
            ("selinux=2", "selinux", Some(true)),
            ("enforcing=0", "selinux", None),
        ];
        for (cmdline, name, want) in cases {
            assert_eq!(
                last_kernel_switch(cmdline, name),
                *want,
                "{cmdline:?} {name}"
            );
        }
    }
}

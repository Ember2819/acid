//! Each command's options, checked against the table in `cli`.
use super::Exit;
use std::ffi::OsString;

/// A long name, a letter, and whether a value follows.
pub type Opt = (&'static str, Option<char>, bool);

pub struct Spec {
    /// One or two words, such as `tab rename`.
    pub name: &'static str,
    pub usage: &'static str,
    pub about: &'static str,
    pub options: &'static [Opt],
    /// The least and most other arguments.
    pub count: (usize, usize),
    /// Everything from the first plain argument is a program to run.
    pub program: bool,
}

/// Every command takes these.
const COMMON: &[Opt] = &[
    ("session", Some('s'), true),
    ("json", None, false),
    ("help", Some('h'), false),
];

#[derive(Debug, Default)]
pub struct Args {
    options: Vec<(&'static str, String)>,
    pub rest: Vec<String>,
}

fn text(value: OsString) -> Result<String, Exit> {
    value
        .into_string()
        .map_err(|value| Exit::usage(format!("{} is not valid UTF-8", value.display())))
}

impl Args {
    pub fn parse(spec: &Spec, args: impl IntoIterator<Item = OsString>) -> Result<Self, Exit> {
        let mut args = args.into_iter();
        let mut found = Self::default();
        while let Some(arg) = args.next() {
            let arg = text(arg)?;
            if arg == "--" {
                for rest in args.by_ref() {
                    found.rest.push(text(rest)?);
                }
                break;
            }
            // A lone dash and negative numbers are values.
            let number = arg
                .strip_prefix('-')
                .is_some_and(|rest| rest.starts_with(|c: char| c.is_ascii_digit()));
            if !arg.starts_with('-') || arg == "-" || number {
                found.rest.push(arg);
                if spec.program {
                    for rest in args.by_ref() {
                        found.rest.push(text(rest)?);
                    }
                }
                continue;
            }
            let (flag, inline) = match arg.split_once('=') {
                Some((flag, value)) if arg.starts_with("--") => (flag, Some(value.to_owned())),
                _ => (arg.as_str(), None),
            };
            let known = COMMON.iter().chain(spec.options).find(|(long, short, _)| {
                flag.strip_prefix("--") == Some(long)
                    || short
                        .is_some_and(|c| flag.strip_prefix('-') == Some(c.encode_utf8(&mut [0; 4])))
            });
            let Some(&(long, _, takes_value)) = known else {
                return Err(Exit::usage(format!(
                    "Unknown option {flag}. Put -- before text that starts with a dash"
                )));
            };
            let value = match (takes_value, inline) {
                (true, Some(value)) => value,
                (true, None) => text(
                    args.next()
                        .ok_or_else(|| Exit::usage(format!("{flag} needs a value")))?,
                )?,
                (false, None) => String::new(),
                (false, Some(_)) => {
                    return Err(Exit::usage(format!("{flag} does not take a value")));
                }
            };
            found.options.push((long, value));
        }
        let (least, most) = spec.count;
        if !found.has("help") && !(least..=most).contains(&found.rest.len()) {
            let problem = if found.rest.len() < least {
                "Too few arguments".into()
            } else {
                format!("Unexpected argument {:?}", found.rest[most])
            };
            return Err(Exit::usage(problem));
        }
        Ok(found)
    }

    pub fn has(&self, name: &str) -> bool {
        self.options.iter().any(|(option, _)| *option == name)
    }

    /// The last one wins, so a script can append its own.
    pub fn value(&self, name: &str) -> Option<&str> {
        let mut options = self.options.iter().rev();
        options
            .find(|(option, _)| *option == name)
            .map(|(_, value)| value.as_str())
    }

    pub fn all<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a str> {
        self.options
            .iter()
            .filter(move |(option, _)| *option == name)
            .map(|(_, value)| value.as_str())
    }

    pub fn number<T: std::str::FromStr>(&self, name: &str) -> Result<Option<T>, Exit> {
        self.value(name).map(|value| number(value)).transpose()
    }

    /// The one given of several options that exclude each other.
    pub fn choice(&self, names: &[&'static str]) -> Result<Option<&'static str>, Exit> {
        let given: Vec<_> = names.iter().filter(|name| self.has(name)).collect();
        match given[..] {
            [] => Ok(None),
            [name] => Ok(Some(name)),
            [a, b, ..] => Err(Exit::usage(format!("Use --{a} or --{b}, not both"))),
        }
    }
}

pub fn number<T: std::str::FromStr>(value: &str) -> Result<T, Exit> {
    value
        .parse()
        .map_err(|_| Exit::usage(format!("{value:?} is not a valid number")))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(program: bool, count: (usize, usize)) -> Spec {
        Spec {
            name: "test",
            usage: "",
            about: "",
            options: &[("pane", Some('p'), true), ("force", None, false)],
            count,
            program,
        }
    }

    fn parse(spec: &Spec, args: &[&str]) -> Result<Args, Exit> {
        Args::parse(spec, args.iter().map(OsString::from))
    }

    #[test]
    fn options_can_surround_arguments() {
        let spec = spec(false, (1, 2));
        let args = parse(&spec, &["-p", "3", "hello", "--force", "--json"]).unwrap();
        assert_eq!(args.value("pane"), Some("3"));
        assert_eq!(args.rest, ["hello"]);
        assert!(args.has("force") && args.has("json"));
        assert_eq!(parse(&spec, &["-5"]).unwrap().rest, ["-5"]);
        assert_eq!(parse(&spec, &["--", "--force"]).unwrap().rest, ["--force"]);
        assert_eq!(parse(&spec, &["", "é"]).unwrap().rest, ["", "é"]);
    }

    #[test]
    fn a_programs_options_are_its_own() {
        let spec = spec(true, (0, usize::MAX));
        let args = parse(&spec, &["--force", "ls", "--pane", "--", "-h"]).unwrap();
        assert_eq!(args.rest, ["ls", "--pane", "--", "-h"]);
        assert!(!args.has("pane") && !args.has("help"));
    }

    #[test]
    fn mistakes_are_reported() {
        let spec = spec(false, (1, 1));
        for args in [
            &["--nope", "x"][..],
            &["x", "--pane"],
            &["x", "--force=yes"],
            &["x", "y"],
            &[],
        ] {
            assert_eq!(parse(&spec, args).unwrap_err().code, 2, "{args:?}");
        }
    }
}

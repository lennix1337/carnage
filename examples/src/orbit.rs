//! Blood-lang equivalent of `orbit.blood.txt`:
//! Complete CLI program with typed effect/capability traits (`Stdio`, `Env`) and tests.

use crate::derive_cli::{Orbit, UsageError, parse_orbit};

pub trait Stdio {
    fn write_out(&mut self, text: &str) -> Result<(), String>;
}

pub trait Env {
    fn args(&self) -> Vec<String>;
}

#[derive(Debug, PartialEq, Eq)]
pub enum AppError {
    Io(String),
    Usage(UsageError),
}

pub fn describe(o: Orbit) -> String {
    let noun = if o.moons == 1 { "moon" } else { "moons" };
    let state = if o.rings { "on" } else { "off" };
    format!("{} {}, rings {}", o.moons, noun, state)
}

pub fn run(stdio: &mut impl Stdio, env: &impl Env) -> Result<(), AppError> {
    let args = env.args();
    let refs: Vec<&str> = args.iter().map(String::as_str).collect();
    let o = parse_orbit(&refs).map_err(AppError::Usage)?;
    stdio
        .write_out(&format!("{}\n", describe(o)))
        .map_err(AppError::Io)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct MemStdio(String);
    impl Stdio for MemStdio {
        fn write_out(&mut self, text: &str) -> Result<(), String> {
            self.0.push_str(text);
            Ok(())
        }
    }

    struct FixedEnv(Vec<String>);
    impl Env for FixedEnv {
        fn args(&self) -> Vec<String> {
            self.0.clone()
        }
    }

    #[test]
    fn one_moon_by_default() {
        let o = parse_orbit(&[]).unwrap();
        assert_eq!(describe(o), "1 moon, rings off");
    }

    #[test]
    fn moons_and_rings() {
        let o = parse_orbit(&["-n", "3", "--rings"]).unwrap();
        assert_eq!(describe(o), "3 moons, rings on");
    }

    #[test]
    fn run_with_injected_effects() {
        let mut out = MemStdio(String::new());
        let env = FixedEnv(vec!["-n".into(), "3".into(), "--rings".into()]);
        run(&mut out, &env).unwrap();
        assert_eq!(out.0, "3 moons, rings on\n");
    }
}

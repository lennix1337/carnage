//! Blood-lang equivalent of `derive-cli.blood.txt`:
//! Typed CLI parser accepting short, long, and omitted flags with defaults.

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub struct Orbit {
    pub moons: u64,
    pub rings: bool,
}

impl Default for Orbit {
    fn default() -> Self {
        Self {
            moons: 1,
            rings: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsageError(pub String);

pub fn parse_orbit(args: &[&str]) -> Result<Orbit, UsageError> {
    let mut out = Orbit::default();
    let mut i = 0;
    while i < args.len() {
        match args[i] {
            "-n" | "--moons" => {
                let raw = args
                    .get(i + 1)
                    .ok_or_else(|| UsageError("missing value for --moons".into()))?;
                out.moons = raw
                    .parse::<u64>()
                    .map_err(|_| UsageError(format!("invalid u64 for --moons: {raw}")))?;
                i += 2;
            }
            "-r" | "--rings" => {
                out.rings = true;
                i += 1;
            }
            other => return Err(UsageError(format!("unknown flag: {other}"))),
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generated_parser_accepts_short_long_and_omitted_options() {
        let base = parse_orbit(&[]).unwrap();
        assert!(!base.rings && base.moons == 1);

        let saturn = parse_orbit(&["-n", "3", "--rings"]).unwrap();
        assert!(saturn.rings && saturn.moons == 3);

        let more = parse_orbit(&["--moons", "5", "-r"]).unwrap();
        assert!(more.rings && more.moons == 5);
    }
}

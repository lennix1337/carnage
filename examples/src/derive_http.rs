//! Blood-lang equivalent of `derive-http.blood.txt`:
//! Typed HTTP route builder with RFC 3986 path-segment percent encoding.

pub struct SkyUrl;

impl SkyUrl {
    /// Build `GET /charts/{name}`, guaranteeing `name` stays inside one path segment.
    pub fn chart(&self, name: &str) -> String {
        let mut out = String::from("/charts/");
        for b in name.bytes() {
            if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
                out.push(b as char);
            } else {
                out.push_str(&format!("%{b:02X}"));
            }
        }
        out
    }
}

pub fn link(name: &str) -> String {
    SkyUrl.chart(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chart_name_stays_in_one_path_segment() {
        assert_eq!(link("Lyra"), "/charts/Lyra");
        assert_eq!(link("Ursa Major"), "/charts/Ursa%20Major");
        assert_eq!(link("Orion"), "/charts/Orion");
        assert_eq!(link("a/b"), "/charts/a%2Fb");
    }
}

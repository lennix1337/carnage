//! Blood-lang equivalent of `derive-json.blood.txt`:
//! Compile-time JSON serialization with `rename` and `omit_empty` (`skip_serializing_if`).

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Observation {
    #[serde(rename = "target")]
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub crater: Option<String>,
}

pub fn record(o: &Observation) -> String {
    serde_json::to_string(o).expect("Observation serialization is infallible")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_crater_is_absent_from_encoded_observation() {
        let o = Observation {
            name: "Mimas".into(),
            crater: None,
        };
        assert_eq!(record(&o), r#"{"target":"Mimas"}"#);

        let tagged = Observation {
            name: "Mimas".into(),
            crater: Some("Herschel".into()),
        };
        let encoded = record(&tagged);
        assert_eq!(encoded, r#"{"target":"Mimas","crater":"Herschel"}"#);

        let again: Observation = serde_json::from_str(&encoded).unwrap();
        assert_eq!(again.crater.as_deref(), Some("Herschel"));
    }
}

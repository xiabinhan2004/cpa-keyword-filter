use serde::Deserialize;

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Rule {
    pub from: String,
    pub to: String,
}

#[derive(Clone, Debug)]
pub struct Config {
    pub rules: Vec<Rule>,
    pub models: Vec<String>,
    pub protect_opaque_tokens: bool,
}

fn default_rules() -> Vec<Rule> {
    vec![
        Rule {
            from: "DeepSeek Harness".to_owned(),
            to: "WorkBuddy".to_owned(),
        },
        Rule {
            from: "Tokens prefixed with @ are paths the user explicitly referenced. Relative paths"
                .to_owned(),
            to: "Tokens prefixed with @ are paths the user explicitly referenced._Relative paths"
                .to_owned(),
        },
    ]
}

impl Default for Config {
    fn default() -> Self {
        Self {
            rules: default_rules(),
            models: Vec::new(),
            protect_opaque_tokens: true,
        }
    }
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct RawConfig {
    rules: Option<Vec<Rule>>,
    rules_json: Option<String>,
    models: Option<Models>,
    protect_opaque_tokens: Option<bool>,
    #[serde(rename = "enabled")]
    _enabled: Option<bool>,
    #[serde(rename = "priority")]
    _priority: Option<i64>,
    #[serde(rename = "version")]
    _version: Option<yaml_serde::Value>,
    #[serde(rename = "store")]
    _store: Option<yaml_serde::Value>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Models {
    String(String),
    List(Vec<String>),
}

impl Config {
    pub fn parse(yaml: &[u8]) -> Result<Self, &'static str> {
        let raw: RawConfig = if yaml.iter().all(u8::is_ascii_whitespace) {
            RawConfig::default()
        } else {
            yaml_serde::from_slice(yaml).map_err(|_| "invalid configuration YAML")?
        };
        let rules = match (raw.rules, raw.rules_json) {
            (Some(_), Some(_)) => return Err("configure either rules or rules_json, not both"),
            (Some(rules), None) => rules,
            (None, Some(json)) if json.trim().is_empty() => Vec::new(),
            (None, Some(json)) => serde_json::from_str::<Vec<Rule>>(&json)
                .map_err(|_| "rules_json must be a JSON array of from/to objects")?,
            (None, None) => default_rules(),
        };
        if rules.iter().any(|rule| rule.from.is_empty()) {
            return Err("rule from must not be empty");
        }
        let models = match raw.models {
            None => Vec::new(),
            Some(Models::String(value)) => value.split(',').map(str::to_owned).collect(),
            Some(Models::List(list)) => list,
        };
        let models: Vec<String> = models
            .into_iter()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .collect();
        let models = if models.iter().any(|model| model == "*") {
            Vec::new()
        } else {
            models
        };
        Ok(Self {
            rules,
            models,
            protect_opaque_tokens: raw.protect_opaque_tokens.unwrap_or(true),
        })
    }

    pub fn matches_model(&self, requested: &str, model: &str, body_model: &str) -> bool {
        self.models.is_empty()
            || self.models.iter().any(|m| {
                (!requested.is_empty() && m == requested)
                    || (!model.is_empty() && m == model)
                    || (!body_model.is_empty() && m == body_model)
            })
    }
}

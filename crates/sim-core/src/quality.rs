use serde::{Deserialize, Serialize};

use crate::error::{Error, Result, ValidationError};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Quality {
    #[default]
    Good,
    Uncertain,
    Bad,
}

impl Quality {
    pub fn parse(value: &str, pointer: &str) -> Result<Self> {
        match value {
            "good" => Ok(Self::Good),
            "uncertain" => Ok(Self::Uncertain),
            "bad" => Ok(Self::Bad),
            other => Err(Error::Validation(ValidationError::new(
                pointer,
                format!("quality must be good/uncertain/bad, got {other:?}"),
            ))),
        }
    }
}

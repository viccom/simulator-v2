use std::path::{Path, PathBuf};

use sim_core::validate::validate_script_name;

use crate::script::LuaScript;
use crate::{Error, Result};

pub fn load_script(root: &Path, name: &str) -> Result<LuaScript> {
    validate_script_name(name, "/script")?;
    let path: PathBuf = root.join(name);
    let source = std::fs::read_to_string(&path)
        .map_err(|error| Error::Script(format!("cannot read {}: {error}", path.display())))?;
    Ok(LuaScript {
        name: name.to_string(),
        path,
        source,
    })
}

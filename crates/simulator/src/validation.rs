//! One pure validation entry shared by `simulator check`, the config API and
//! candidate saves (D94/C2).

use std::path::Path;

use sim_core::config::PlantFile;
use sim_core::model::Model;

use crate::manager::{validate_driver_configs_report, DriverConfigWarning};

pub fn load_and_validate(path: &Path) -> anyhow::Result<(Model, Vec<DriverConfigWarning>)> {
    let model = Model::load(path)?;
    let warnings = validate_model_runtime(&model)?;
    Ok((model, warnings))
}

pub fn validate_candidate(
    file: PlantFile,
    path: &Path,
) -> anyhow::Result<(Model, Vec<DriverConfigWarning>)> {
    let model = Model::from_file(file, path)?;
    let warnings = validate_model_runtime(&model)?;
    Ok((model, warnings))
}

fn validate_model_runtime(model: &Model) -> anyhow::Result<Vec<DriverConfigWarning>> {
    #[cfg(feature = "lua")]
    sim_lua::runtime::validate_model(model).map_err(|error| anyhow::anyhow!(error.to_string()))?;
    #[cfg(not(feature = "lua"))]
    if model.devices.values().any(|device| device.script.is_some())
        || model
            .device_types
            .values()
            .any(|device_type| device_type.default_script.is_some())
    {
        anyhow::bail!(
            "this binary was built without the `lua` feature; device scripts are unavailable"
        );
    }
    validate_driver_configs_report(model)
}

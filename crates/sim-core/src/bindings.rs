use serde_yaml::{Mapping, Value};

use crate::config::Bindings;

pub fn merge_bindings(base: &Bindings, overlay: &Bindings) -> Bindings {
    let mut out = base.clone();
    for (protocol, value) in overlay {
        if value.is_null() {
            out.remove(protocol);
            continue;
        }
        let merged = match out.get(protocol) {
            Some(base_value) => merge_value(base_value, value),
            None => value.clone(),
        };
        out.insert(protocol.clone(), merged);
    }
    out
}

pub fn merge_value(base: &Value, overlay: &Value) -> Value {
    match (base, overlay) {
        (Value::Mapping(base_map), Value::Mapping(overlay_map)) => {
            Value::Mapping(merge_mapping(base_map, overlay_map))
        }
        _ => overlay.clone(),
    }
}

fn merge_mapping(base: &Mapping, overlay: &Mapping) -> Mapping {
    let mut out = base.clone();
    for (key, value) in overlay {
        if value.is_null() {
            out.remove(key);
            continue;
        }
        let merged = match out.get(key) {
            Some(base_value) => merge_value(base_value, value),
            None => value.clone(),
        };
        out.insert(key.clone(), merged);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_yaml::from_str;

    #[test]
    fn deep_merge_and_null_delete() {
        let base: Bindings = from_str(
            r#"
modbus:
  unit_id: 1
  blocks:
    holding_register: { base: 0, size: 100 }
  scale: 1
"#,
        )
        .unwrap();
        let overlay: Bindings = from_str(
            r#"
modbus:
  unit_id: 2
  scale: null
"#,
        )
        .unwrap();
        let merged = merge_bindings(&base, &overlay);
        let modbus = merged.get("modbus").unwrap();
        let map = modbus.as_mapping().unwrap();
        assert_eq!(
            map.get(Value::String("unit_id".into())).unwrap().as_u64(),
            Some(2)
        );
        assert!(map.get(Value::String("scale".into())).is_none());
        assert!(map.get(Value::String("blocks".into())).is_some());
    }

    #[test]
    fn arrays_replace() {
        let base: Value = from_str("a: [1, 2]\n").unwrap();
        let overlay: Value = from_str("a: [3]\n").unwrap();
        assert_eq!(merge_value(&base, &overlay), overlay);
    }
}

use mlua::Lua;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Manifest {
    pub on_init: bool,
    pub on_tick: bool,
    pub on_write: bool,
    pub on_start: bool,
    pub on_stop: bool,
}

impl Manifest {
    pub fn any(&self) -> bool {
        self.on_init || self.on_tick || self.on_write || self.on_start || self.on_stop
    }
}

pub fn detect(lua: &Lua) -> Manifest {
    let globals = lua.globals();
    Manifest {
        on_init: globals.get::<mlua::Function>("on_init").is_ok(),
        on_tick: globals.get::<mlua::Function>("on_tick").is_ok(),
        on_write: globals.get::<mlua::Function>("on_write").is_ok(),
        on_start: globals.get::<mlua::Function>("on_start").is_ok(),
        on_stop: globals.get::<mlua::Function>("on_stop").is_ok(),
    }
}

use std::collections::HashMap;

#[derive(Debug, Clone, Default)]
pub struct SessionNamesState {
    pub names: HashMap<String, String>,
}

impl SessionNamesState {
    pub fn new() -> Self {
        Self::default()
    }
}

pub mod compat;
pub mod magic;
pub mod teleport;

use crate::machine::{Call, Cx, Reply, Step};
use serde_json::Value;

#[derive(Default)]
pub(crate) struct BankCallback {
    pending: bool,
}

impl BankCallback {
    pub(crate) fn read<T>(
        &mut self,
        cx: &mut Cx<'_>,
        hook: usize,
        args: impl FnOnce() -> Vec<Value>,
    ) -> Result<Value, Step<T>> {
        if !self.pending {
            self.pending = true;
            return Err(Step::Call(Call { hook, args: args() }));
        }
        self.pending = false;
        match cx.reply() {
            Some(Reply::Threw(thrown)) => Err(Step::Fail(thrown)),
            Some(Reply::Value(value)) => Ok(value),
            None => Ok(Value::Null),
        }
    }
}

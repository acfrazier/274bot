//! Decode menu arguments and apply native decisions on the row clock.
use super::js::whole;
use super::{with_scene, Host, Poll};
use crate::scene::observed::MakeProduct;
use crate::task::{Start, Tick};
use script::interact::InteractReq;
use script::production::menu::{self, Action, MakeButton, Request};
pub use script::production::menu::{MODAL_WAIT_MS, PANEL_WAIT_MS};
use script::production::MakeXProduct;
use serde::Deserialize;
use serde_json::Value;

impl MakeXProduct for MakeProduct {
    fn object_id(&self) -> i32 {
        self.object_id
    }

    fn make_x_component_id(&self) -> Option<i32> {
        self.buttons
            .iter()
            .find(|button| button.qty == -1 && button.com_id >= 0)
            .map(|button| button.com_id)
    }

    fn fixed_quantity_component_id(&self, quantity: i32) -> Option<i32> {
        let component_id = self
            .buttons
            .iter()
            .find(|button| button.qty == quantity)?
            .com_id;
        (component_id >= 0).then_some(component_id)
    }
}

impl menu::Product for MakeProduct {
    fn name(&self) -> &str {
        &self.name
    }
    fn buttons(&self) -> &[MakeButton] {
        &self.buttons
    }
}
/// The `ChatDialog` method.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Kind {
    Make,
    MakeOne,
    MakeX,
    MakeFromPanel,
    MakeFromPanelMax,
    ChooseOption,
    Continue,
}

#[derive(Deserialize)]
pub struct ChatArgs {
    kind: Kind,
    /// The product / option / panel row text; absent picks the first.
    #[serde(default, rename = "match")]
    match_name: Option<String>,
    #[serde(default)]
    count: Value,
    /// `makeFromPanel`'s op label; absent presses the first posted op.
    #[serde(default)]
    op: Option<String>,
}

impl ChatArgs {
    fn request(&self) -> Request<'_> {
        let name = self.match_name.as_deref().unwrap_or_default();
        match self.kind {
            Kind::Make => Request::Make(name),
            Kind::MakeOne => Request::MakeOne(name),
            Kind::MakeX => Request::MakeX(
                name,
                whole(&self.count)
                    .and_then(|n| i32::try_from(n).ok())
                    .filter(|n| *n >= 0),
            ),
            Kind::ChooseOption => Request::Choose(name),
            Kind::Continue => Request::Continue,
            Kind::MakeFromPanel => Request::Panel(name, self.op.as_deref()),
            Kind::MakeFromPanelMax => Request::PanelMax(name),
        }
    }
}
pub struct ChatDialog(menu::Run);
impl ChatDialog {
    pub fn begin(args: ChatArgs, host: &mut dyn Host) -> Start<Self, bool> {
        let planned = with_scene(host, |scene| scene.menu().plan(args.request()));
        match planned {
            Ok(Some(plan)) => {
                host.emit(plan.op);
                if let Some(ms) = plan.run.window_ms() {
                    host.clock().arm(ms);
                }
                Start::Run(Self(plan.run))
            }
            Ok(None) => Start::Done(false),
            Err(err) => Start::Refuse(err.to_string()),
        }
    }
    pub fn step(&mut self, host: &mut dyn Host) -> Poll<bool> {
        let expired = self.0.window_ms().is_some() && host.clock().bound_reached();
        match with_scene(host, |scene| self.0.step(&scene.menu(), expired)) {
            Action::Done(ok) => return Tick::Done(ok),
            Action::Wait => {}
            Action::AnswerCount(value) => {
                host.clock().arm(menu::COUNT_CLOSE_MS);
                host.emit(InteractReq::AnswerCount { value });
            }
            Action::WaitMenuClose => host.clock().arm(menu::MAKE_MENU_MS),
        }
        Tick::Wait
    }
}

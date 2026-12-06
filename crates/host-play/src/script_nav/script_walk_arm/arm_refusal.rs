use super::*;

impl ScriptWalkArm {
    pub(crate) fn publish_refusal(
        &self,
        to: WorldTile,
        radius: i32,
        allow_teleports: bool,
        request_id: u64,
    ) {
        let mut navs = self.navs.lock().expect("navs mutex poisoned");
        let bot = navs.entry(self.name.clone()).or_default();
        // Do not bump route_generation or clear a retained route / bank-fetch.
        bot.note_failure(
            bot.route_generation,
            request_id,
            to,
            radius,
            allow_teleports,
        );
    }

    /// A native walk the host will not arm gets its typed `Refused` terminal
    /// and never publishes through the Load walk outcome: that guard is
    /// released only by an isolate snapshot a compiled slot never posts.
    pub(super) fn refuse_native(&self, authority: script::native::HostAuthority) {
        self.refuse_native_with_detail(authority, None);
    }

    pub(super) fn refuse_native_with_detail(
        &self,
        authority: script::native::HostAuthority,
        detail: Option<Arc<str>>,
    ) {
        if !authority.live() {
            return;
        }
        let mut navs = self.navs.lock().expect("navs mutex poisoned");
        navs.entry(self.name.clone())
            .or_default()
            .refuse_native_with_detail(authority, detail);
    }

    pub(super) fn refuse(
        &self,
        to: WorldTile,
        radius: i32,
        allow_teleports: bool,
        request_id: u64,
        native: Option<&script::native::HostAuthority>,
        detail: Option<Arc<str>>,
    ) {
        match native {
            Some(authority) => self.refuse_native_with_detail(authority.clone(), detail),
            None => self.publish_refusal(to, radius, allow_teleports, request_id),
        }
    }
}

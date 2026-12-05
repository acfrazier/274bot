use crate::snapshot::{
    ChatLineView, ItemView, SideTabView, WidgetRoot, WidgetVarpBindingView, WidgetView,
};

pub(crate) trait WidgetQueryView {
    fn view_component_id(&self) -> i32;
    fn view_layer_id(&self) -> i32;
    fn view_parent_id(&self) -> i32;
    fn view_root_component_id(&self) -> i32;
    fn view_root(&self) -> WidgetRoot;
    fn view_if_type(&self) -> i32;
    fn view_button_type(&self) -> i32;
    fn view_client_code(&self) -> i32;
    fn view_button_text(&self) -> Option<&str>;
    fn view_target_base(&self) -> Option<&str>;
    fn view_model_type(&self) -> i32;
    fn view_model_id(&self) -> i32;
    fn view_varp_bindings(&self) -> &[WidgetVarpBindingView];
    fn view_hidden(&self) -> bool;
    fn view_text(&self) -> Option<&str>;
    fn view_alternate_text(&self) -> Option<&str>;
    fn view_actions(&self) -> &[Option<String>];
    fn view_items(&self) -> &[ItemView];
}

pub(crate) trait SideTabQueryView {
    fn view_index(&self) -> i32;
    fn view_root_component_id(&self) -> i32;
    fn view_available(&self) -> bool;
    fn view_active(&self) -> bool;
    fn view_visible(&self) -> bool;
    fn view_widgets(&self) -> &[WidgetView];
}

pub(crate) trait ChatQueryView {
    fn view_if_type(&self) -> i32;
    fn view_username(&self) -> Option<&str>;
    fn view_text(&self) -> &str;
    fn view_sequence(&self) -> i32;
}
impl WidgetQueryView for WidgetView {
    fn view_component_id(&self) -> i32 {
        self.component_id
    }
    fn view_layer_id(&self) -> i32 {
        self.layer_id
    }
    fn view_parent_id(&self) -> i32 {
        self.parent_id
    }
    fn view_root_component_id(&self) -> i32 {
        self.root_component_id
    }
    fn view_root(&self) -> WidgetRoot {
        self.root
    }
    fn view_if_type(&self) -> i32 {
        self.type_
    }
    fn view_button_type(&self) -> i32 {
        self.button_type
    }
    fn view_client_code(&self) -> i32 {
        self.client_code
    }
    fn view_button_text(&self) -> Option<&str> {
        self.button_text.as_deref()
    }
    fn view_target_base(&self) -> Option<&str> {
        self.target_base.as_deref()
    }
    fn view_model_type(&self) -> i32 {
        self.model_type
    }
    fn view_model_id(&self) -> i32 {
        self.model_id
    }
    fn view_varp_bindings(&self) -> &[WidgetVarpBindingView] {
        &self.varp_bindings
    }
    fn view_hidden(&self) -> bool {
        self.hidden
    }
    fn view_text(&self) -> Option<&str> {
        self.text.as_deref()
    }
    fn view_alternate_text(&self) -> Option<&str> {
        self.alternate_text.as_deref()
    }
    fn view_actions(&self) -> &[Option<String>] {
        &self.actions
    }
    fn view_items(&self) -> &[ItemView] {
        &self.items
    }
}

impl SideTabQueryView for SideTabView {
    fn view_index(&self) -> i32 {
        self.index
    }
    fn view_root_component_id(&self) -> i32 {
        self.root_component_id
    }
    fn view_available(&self) -> bool {
        self.available
    }
    fn view_active(&self) -> bool {
        self.active
    }
    fn view_visible(&self) -> bool {
        self.visible
    }
    fn view_widgets(&self) -> &[WidgetView] {
        &self.widgets
    }
}

impl ChatQueryView for ChatLineView {
    fn view_if_type(&self) -> i32 {
        self.type_
    }
    fn view_username(&self) -> Option<&str> {
        self.username.as_deref()
    }
    fn view_text(&self) -> &str {
        &self.text
    }
    fn view_sequence(&self) -> i32 {
        self.sequence
    }
}

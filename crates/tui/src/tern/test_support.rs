//! A fleet of two bots with a ready Lumbridge scene copied in: what the
//! pump leaves in the app while the viewport is demanded.

use std::time::Instant;

use frontend_core::views::FleetRow;
use frontend_core::Phase;

use crate::app::TuiApp;
use crate::vector::scene::camera::Angles;
use crate::vector::scene::fixture;

pub(crate) fn scene_app() -> TuiApp {
    let mut app = TuiApp::new("test");
    let rows = ["ada", "bjorn"]
        .map(|name| FleetRow::fixture(name, Phase::Ready, Some(3), None))
        .into();
    app.fleet_model.set_universe_for_test(rows, &[]);
    app.names = vec!["ada".to_owned(), "bjorn".to_owned()];
    app.select_bot("bjorn");
    app.scene.input = fixture::lumbridge();
    app.scene
        .camera
        .observe(Angles::new(512, 200), Instant::now());
    app
}

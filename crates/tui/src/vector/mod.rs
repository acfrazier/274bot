//! Oscilloscope / vector-monitor phosphor for `tui-play --vector-demo`,
//! plus the WalkTo radar pane ([`radar`]).
//!
//! Pure intensity engine ([`phosphor`]), a braille [`widget`], the headed
//! [`demo`] runner, cache-model [`model`] wireframes, and game radar
//! geometry ([`radar`]).

pub mod demo;
pub mod model;
pub mod phosphor;
pub mod radar;
pub mod widget;

pub use demo::{draw_scene, run_demo, run_model_demo, Scene};
pub use phosphor::{Beam, Phosphor, DEFAULT_TAU};
pub use radar::{draw_radar, RadarInput, RadarState};
pub use widget::VectorWidget;

#[cfg(test)]
mod tests {
    #[test]
    fn parse_args_from_vector_demo_sets_the_flag() {
        let args = crate::bin::parse_args_from(["--vector-demo"]).expect("flag is known");
        assert!(args.vector_demo);
        assert!(args.vector_scene.is_none());
        assert!(args.live.is_none());
    }

    #[test]
    fn parse_args_from_vector_scene_selects_starting_scene() {
        let args = crate::bin::parse_args_from(["--vector-demo", "--vector-scene", "3"])
            .expect("scene flag is known");
        assert!(args.vector_demo);
        assert_eq!(args.vector_scene, Some(3));
        assert!(crate::bin::parse_args_from(["--vector-scene", "0"]).is_err());
        assert!(crate::bin::parse_args_from(["--vector-scene", "5"]).is_err());
        assert!(crate::bin::parse_args_from(["--vector-scene", "nope"]).is_err());
    }

    #[test]
    fn demo_flags_reject_live_and_models_with_a_scene() {
        assert!(crate::bin::parse_args_from(["--vector-demo", "--live", "script_x"]).is_err());
        assert!(crate::bin::parse_args_from(["--vector-models", "--vector-scene", "2"]).is_err());
        let models = crate::bin::parse_args_from(["--vector-models"]).expect("models alone");
        assert!(models.vector_demo && models.vector_models);
    }

    #[test]
    fn parse_args_from_vector_models_sets_the_flag() {
        let args = crate::bin::parse_args_from(["--vector-demo", "--vector-models"])
            .expect("models flag is known");
        assert!(args.vector_demo);
        assert!(args.vector_models);
        let implied = crate::bin::parse_args_from(["--vector-models"]).expect("implies demo");
        assert!(implied.vector_demo);
        assert!(implied.vector_models);
    }
}

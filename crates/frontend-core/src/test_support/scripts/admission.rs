//! Work-admission fixtures: the holder that occupies every admission slot,
//! so a test can watch later preparations refuse.

/// WorkAdmission fully occupied: every later preparation refuses until one
/// of these tasks settles. The holder keeps the tasks alive; dropping it
/// releases them.
pub struct SaturatedAdmission {
    tasks: Vec<script::preparation::PreparedTask<()>>,
}

impl SaturatedAdmission {
    /// The number of occupying tasks.
    pub fn len(&self) -> usize {
        self.tasks.len()
    }

    /// Whether any task occupies admission.
    pub fn is_empty(&self) -> bool {
        self.tasks.is_empty()
    }
}

/// Occupy every WorkAdmission slot (tests).
pub fn saturate_work_admission() -> SaturatedAdmission {
    let input =
        script::preparation::PreparationInput::new(1, 0, 0, 0).expect("admission test input");
    let mut tasks = Vec::new();
    loop {
        match script::preparation::submit(
            script::preparation::PreparationKind::Profile,
            api::identity::Scope::Process,
            input,
            |_| (),
        ) {
            Ok(task) => {
                tasks.push(task);
                assert!(
                    tasks.len() <= 64,
                    "WorkAdmission accepted more jobs than its fixed bound"
                );
            }
            Err(script::preparation::PreparationError::Refused(
                api::work::SubmissionRefusal::Full,
            )) => break,
            Err(error) => panic!("could not occupy WorkAdmission: {error}"),
        }
    }
    for task in &tasks {
        wait_for_preparation(task);
    }
    SaturatedAdmission { tasks }
}

/// Pump one preparation task until it settles (frontend-core-internal; the
/// occupying helper above is the tests' entry point).
pub(crate) fn wait_for_preparation(task: &script::preparation::PreparedTask<()>) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while !task.is_finished() {
        assert!(
            std::time::Instant::now() < deadline,
            "WorkAdmission preparation did not settle"
        );
        std::thread::yield_now();
    }
}

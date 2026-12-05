use super::*;

impl<'a> SnapshotView<'a> {
    pub fn journal_widgets(
        &self,
        root: i32,
        title_component: i32,
    ) -> Option<Observed<JournalWidgetView<'a>>> {
        let snapshot = self.snapshot?;
        if !snapshot.ingame() || root < 0 || snapshot.modals().main != root {
            return None;
        }
        let widgets = snapshot.widgets();
        let title = widgets
            .iter()
            .find(|widget| {
                widget.root == super::WidgetRoot::Main
                    && widget.root_component_id == root
                    && widget.component_id == title_component
                    && !widget.hidden
            })?
            .text
            .as_deref()?;
        Some(Observed {
            value: JournalWidgetView {
                title,
                root,
                title_component,
                widgets,
            },
            stamp: self.stamp,
        })
    }

    pub fn main_modal(&self) -> Option<Observed<JournalModalView<'_>>> {
        let snapshot = self.snapshot?;
        snapshot.ingame().then(|| Observed {
            value: JournalModalView {
                root: snapshot.modals().main,
                texts: snapshot.main_modal_texts(),
            },
            stamp: self.stamp,
        })
    }

    pub(super) fn ingame(&self) -> Option<&'a GameSnapshot> {
        let snapshot = self.snapshot?;
        snapshot.ingame().then_some(snapshot)
    }

    pub(super) fn scene_ready(&self) -> Option<&'a GameSnapshot> {
        let snapshot = self.ingame()?;
        (snapshot.scene_state() == 2).then_some(snapshot)
    }

    /// Bounded projectile rows: local-target threats first, then targeted
    /// launches from the local tile. An empty list is observed once the scene
    /// is ready; before then it is unavailable.
    pub fn projectiles(&self) -> Option<Observed<&'a [ProjectileView]>> {
        let snapshot = self.scene_ready()?;
        Some(Observed {
            value: snapshot.projectiles(),
            stamp: self.stamp,
        })
    }

    /// The four raw local hitmarks once the scene and player family are ready.
    pub fn hitmarks(&self) -> Option<Observed<HitmarksView>> {
        let snapshot = self.scene_ready()?;
        if !snapshot.players_available {
            return None;
        }
        snapshot.local_player()?;
        Some(Observed {
            value: *snapshot.hitmarks()?,
            stamp: self.stamp,
        })
    }

    /// The local player's [`AttackMarks`] once the scene and player family
    /// are ready and hit data has posted.
    pub fn local_attack_marks(&self) -> Option<Observed<super::AttackMarks>> {
        let snapshot = self.scene_ready()?;
        if !snapshot.players_available {
            return None;
        }
        Some(Observed {
            value: snapshot.local_attack_marks()?,
            stamp: self.stamp,
        })
    }
}

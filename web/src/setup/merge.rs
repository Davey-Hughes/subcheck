//! Three-way merge for a Settings draft and the latest saved settings.

use crate::msg::{Llm, Settings};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Field {
    Chosen,
    Langs,
    Jobs,
    Lines,
    Palette,
    Model(Llm),
    /// The address and key must stay together so a key never goes to a different server.
    Access(Llm),
}

impl Field {
    pub fn copy(self, from: &Settings, to: &mut Settings) {
        match self {
            Self::Chosen => to.chosen = from.chosen,
            Self::Langs => to.langs.clone_from(&from.langs),
            Self::Jobs => to.jobs = from.jobs,
            Self::Lines => to.lines = from.lines,
            Self::Palette => to.palette = from.palette,
            Self::Model(llm) => to
                .services
                .get_mut(llm)
                .model
                .clone_from(&from.services.get(llm).model),
            Self::Access(llm) => {
                let from = from.services.get(llm);
                let to = to.services.get_mut(llm);
                to.url.clone_from(&from.url);
                to.key.clone_from(&from.key);
            }
        }
    }

    fn same(self, left: &Settings, right: &Settings) -> bool {
        match self {
            Self::Chosen => left.chosen == right.chosen,
            Self::Langs => left.langs == right.langs,
            Self::Jobs => left.jobs == right.jobs,
            Self::Lines => left.lines == right.lines,
            Self::Palette => left.palette == right.palette,
            Self::Model(llm) => left.services.get(llm).model == right.services.get(llm).model,
            Self::Access(llm) => {
                let left = left.services.get(llm);
                let right = right.services.get(llm);
                left.url == right.url && left.key == right.key
            }
        }
    }
}

pub fn merge(base: &Settings, mine: &Settings, saved: &Settings) -> Result<Settings, Vec<Field>> {
    let (merged, conflicts) = merge_fields(base, mine, saved);
    if conflicts.is_empty() {
        Ok(merged)
    } else {
        Err(conflicts)
    }
}

pub struct VisitMerge {
    pub active: Settings,
    pub edits: Settings,
    pub base: Settings,
    pub held_access: Vec<Field>,
}

pub fn reconcile_visit(
    base: &Settings,
    mine: &Settings,
    saved: &Settings,
    mut held_access: Vec<Field>,
) -> VisitMerge {
    let (mut active, conflicts) = merge_fields(base, mine, saved);
    let mut edits = active.clone();
    let mut rebased = saved.clone();
    for field in conflicts {
        field.copy(mine, &mut edits);
        field.copy(base, &mut rebased);
        if matches!(field, Field::Access(_)) && !held_access.contains(&field) {
            held_access.push(field);
        }
    }
    // Only an explicit Save can reactivate a sidelined access edit, even if
    // the current stored address and key no longer conflict with its baseline.
    for field in &held_access {
        field.copy(saved, &mut active);
        field.copy(mine, &mut edits);
        field.copy(base, &mut rebased);
    }
    VisitMerge {
        active,
        edits,
        base: rebased,
        held_access,
    }
}

fn merge_fields(base: &Settings, mine: &Settings, saved: &Settings) -> (Settings, Vec<Field>) {
    let general = [
        Field::Chosen,
        Field::Langs,
        Field::Jobs,
        Field::Lines,
        Field::Palette,
    ];
    let providers = Llm::ALL
        .into_iter()
        .flat_map(|llm| [Field::Model(llm), Field::Access(llm)]);
    let mut merged = saved.clone();
    let mut conflicts = Vec::new();

    for field in general.into_iter().chain(providers) {
        if field.same(mine, base) || field.same(mine, saved) {
            continue;
        }
        if field.same(saved, base) {
            field.copy(mine, &mut merged);
        } else {
            conflicts.push(field);
        }
    }

    (merged, conflicts)
}

#[cfg(test)]
mod tests {
    use super::{Field, merge, reconcile_visit};
    use crate::msg::{Llm, Palette, Settings};

    #[test]
    fn merges_disjoint_edits() {
        let base = Settings::default();
        let mine = Settings {
            chosen: Llm::OpenAi,
            jobs: Some(4),
            ..base.clone()
        };
        let saved = Settings {
            langs: "eng jpn".into(),
            lines: Some(50),
            palette: Palette::Tritan,
            ..base.clone()
        };
        let expected = Settings {
            chosen: Llm::OpenAi,
            langs: "eng jpn".into(),
            jobs: Some(4),
            lines: Some(50),
            palette: Palette::Tritan,
            ..base.clone()
        };

        assert_eq!(merge(&base, &mine, &saved), Ok(expected));
    }

    #[test]
    fn accepts_identical_edits() {
        let base = Settings::default();
        let mine = Settings {
            palette: Palette::Monochrome,
            ..base.clone()
        };
        let saved = mine.clone();
        let expected = mine.clone();

        assert_eq!(merge(&base, &mine, &saved), Ok(expected));
    }

    #[test]
    fn preserves_untouched_values() {
        let mut base = Settings {
            langs: "jpn".into(),
            jobs: Some(3),
            ..Settings::default()
        };
        base.services.openrouter.key = "fake-openrouter".into();
        let mine = base.clone();
        let saved = base.clone();
        let expected = base.clone();

        assert_eq!(merge(&base, &mine, &saved), Ok(expected));
    }

    #[test]
    fn merges_hidden_provider_edits() {
        let base = Settings::default();
        let mut mine = base.clone();
        mine.services.openai.model = "local-model".into();
        mine.services.openrouter.key = "fake-openrouter".into();
        let mut saved = base.clone();
        saved.services.openai.key = "fake-openai".into();
        saved.services.ollama.model = "saved-model".into();
        let mut expected = base.clone();
        expected.services.openai.model = "local-model".into();
        expected.services.openai.key = "fake-openai".into();
        expected.services.openrouter.key = "fake-openrouter".into();
        expected.services.ollama.model = "saved-model".into();

        assert_eq!(merge(&base, &mine, &saved), Ok(expected));
    }

    #[test]
    fn reports_every_conflicting_field() {
        let base = Settings::default();
        let mut mine = base.clone();
        mine.jobs = Some(2);
        mine.services.openai.model = "local-model".into();
        let mut saved = base.clone();
        saved.jobs = Some(4);
        saved.services.openai.model = "saved-model".into();

        assert_eq!(
            merge(&base, &mine, &saved),
            Err(vec![Field::Jobs, Field::Model(Llm::OpenAi)])
        );
    }

    #[test]
    fn visit_uses_saved_access_and_keeps_the_original_pair_for_review() {
        let mut base = Settings::default();
        base.services.other.url = "https://original.example.test/v1".into();
        base.services.other.key = "fake-original".into();
        let mut mine = base.clone();
        mine.services.other.key = "fake-visit".into();
        mine.langs = "jpn".into();
        let mut saved = base.clone();
        saved.services.other.url = "https://saved.example.test/v1".into();
        saved.services.other.key = "fake-saved".into();
        saved.palette = Palette::Tritan;

        let visit = reconcile_visit(&base, &mine, &saved, Vec::new());
        let mut active = saved.clone();
        active.langs = "jpn".into();
        let mut edits = mine;
        edits.palette = Palette::Tritan;
        base.palette = Palette::Tritan;
        assert_eq!(visit.active, active);
        assert_eq!(visit.edits, edits);
        assert_eq!(visit.base, base);

        saved.palette = Palette::Monochrome;
        saved.services.other.key.clear();
        let visit = reconcile_visit(&visit.base, &visit.edits, &saved, visit.held_access);
        let mut active = saved.clone();
        active.langs = "jpn".into();
        assert_eq!(visit.active, active);
        assert_eq!(
            merge(&visit.base, &visit.edits, &saved),
            Err(vec![Field::Access(Llm::Other)])
        );
    }

    #[test]
    fn competing_visit_access_stays_inactive_when_saved_returns_to_baseline() {
        let mut base = Settings::default();
        base.services.other.url = "http://localhost:8000/v1".into();
        let mut mine = base.clone();
        mine.services.other.key = "fake-visit".into();
        mine.langs = "jpn".into();
        let mut saved = base.clone();
        saved.services.other.key = "fake-saved".into();

        let visit = reconcile_visit(&base, &mine, &saved, Vec::new());
        assert_eq!(visit.active.services.other.key, saved.services.other.key);
        let visit = reconcile_visit(&visit.base, &visit.edits, &base, visit.held_access);
        assert_eq!(visit.active.services.other.key, "");
        assert_eq!(visit.edits.services.other.key, mine.services.other.key);
        assert_eq!(visit.active.langs, "jpn");
        assert!(merge(&visit.base, &visit.edits, &base).is_ok());
    }

    #[test]
    fn a_visit_edit_that_matches_a_save_does_not_override_a_later_save() {
        let base = Settings::default();
        let mine = Settings {
            palette: Palette::Tritan,
            ..base.clone()
        };
        let visit = reconcile_visit(&base, &mine, &mine, Vec::new());
        let saved = Settings {
            palette: Palette::Monochrome,
            ..base
        };
        let visit = reconcile_visit(&visit.base, &visit.edits, &saved, visit.held_access);
        assert_eq!(visit.active, saved);
        assert_eq!(visit.edits, saved);
        assert_eq!(visit.base, saved);
    }

    #[test]
    fn resolves_address_and_key_together_and_rechecks_after_another_save() {
        let mut base = Settings::default();
        base.services.other.url = "https://original.example.test/v1".into();
        base.services.other.key = "fake-original".into();
        let mut mine = base.clone();
        mine.services.other.key = "fake-mine".into();
        mine.services.other.model = "local-model".into();
        let mut saved = base.clone();
        saved.services.other.url = "https://saved.example.test/v1".into();
        saved.lines = Some(50);

        let access = Field::Access(Llm::Other);
        assert_eq!(merge(&base, &mine, &saved), Err(vec![access]));

        let mut resolved_base = base.clone();
        access.copy(&saved, &mut resolved_base);

        let mut keep_mine = mine.clone();
        keep_mine.lines = Some(50);
        assert_eq!(merge(&resolved_base, &mine, &saved), Ok(keep_mine));

        let mut use_saved = mine.clone();
        access.copy(&saved, &mut use_saved);
        let mut expected = saved.clone();
        expected.services.other.model = "local-model".into();
        assert_eq!(merge(&resolved_base, &use_saved, &saved), Ok(expected));

        let mut newer_save = saved.clone();
        newer_save.services.other.key = "fake-newer".into();
        assert_eq!(merge(&resolved_base, &mine, &newer_save), Err(vec![access]));
        let mut expected = newer_save.clone();
        expected.services.other.model = "local-model".into();
        assert_eq!(merge(&resolved_base, &use_saved, &newer_save), Ok(expected));
    }
}

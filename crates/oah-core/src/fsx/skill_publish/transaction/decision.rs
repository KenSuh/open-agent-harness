//! Decide from the receipt and verified trees. Only the locked writer performs the selected action.

use super::{Acquisition, Dir, Generation, Phase, PublishError, Request, Result, Scope};

pub(super) enum Decision {
    Resume,
    Install,
    Previous {
        replace: bool,
    },
    Current {
        live: Dir,
        published: bool,
        replace: bool,
    },
}

impl Request<'_> {
    pub(super) fn decide(&self, scope: &Scope, generation: &Generation) -> Result<Decision> {
        let record = &generation.record;
        let exact = record.next.matches(self.binding, self.files);
        let review_mismatch = !exact && record.next.binding.review_id == self.binding.review_id;
        match generation.phase {
            Phase::Pending { parked } => {
                if exact && self.expected == record.expected() {
                    return Ok(Decision::Resume);
                }
                if parked {
                    return Err(generation.recovery(PublishError::Pending));
                }
                if review_mismatch {
                    return Err(PublishError::InvalidPayload);
                }
                generation.verify_staged()?;
                if let Some(old) = &record.previous {
                    if let Some(live) = scope.live_tree()? {
                        old.verify(&live)?;
                        self.authorize_update(old)?;
                        return Ok(Decision::Previous {
                            replace: !old.same_bytes(self.files),
                        });
                    }
                    if self.expected.is_some() {
                        return Err(PublishError::Changed);
                    }
                }
                scope.require_vacancy(self.expected)?;
                Ok(Decision::Install)
            }
            Phase::Unstaged { published, backup } => {
                let Some(live) = scope.live_tree()? else {
                    if self.expected.is_some() {
                        return Err(PublishError::Changed);
                    }
                    generation.verify_vacant_history(published, backup)?;
                    if review_mismatch {
                        return Err(PublishError::InvalidPayload);
                    }
                    return Ok(Decision::Install);
                };
                record.next.verify(&live)?;
                if exact {
                    if self.expected.is_some()
                        && self.expected != Some(record.next.binding.review_id.as_str())
                        && self.expected != record.expected()
                    {
                        return Err(PublishError::StaleRevision);
                    }
                } else {
                    self.authorize_update(&record.next)?;
                }
                Ok(Decision::Current {
                    live,
                    published,
                    replace: !exact && !record.next.same_bytes(self.files),
                })
            }
        }
    }

    fn authorize_update(&self, acquisition: &Acquisition) -> Result<()> {
        let revision = self.expected.ok_or(PublishError::Occupied)?;
        if revision != acquisition.binding.review_id {
            return Err(PublishError::StaleRevision);
        }
        if !acquisition.binding.same_source(self.binding) {
            return Err(PublishError::SourceMismatch);
        }
        if revision == self.binding.review_id {
            return Err(PublishError::InvalidPayload);
        }
        Ok(())
    }
}

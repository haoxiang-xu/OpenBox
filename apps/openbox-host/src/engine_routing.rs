//! Deterministic, in-memory routing contract; no installation or trust validation.

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Eligibility {
    pub engine: String,
    pub platform: String,
    pub host_contract: String,
    pub authentication: String,
    pub permission_profile: String,
    pub state_schema: String,
}

impl Eligibility {
    fn complete(&self) -> bool {
        [
            &self.engine,
            &self.platform,
            &self.host_contract,
            &self.authentication,
            &self.permission_profile,
            &self.state_schema,
        ]
        .iter()
        .all(|value| !value.trim().is_empty())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Channel {
    Candidate,
    Stable,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bundle {
    pub digest: String,
    pub channel: Channel,
    pub qualified: Vec<Eligibility>,
    pub revoked: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pin {
    pub digest: String,
    pub eligibility: Eligibility,
}

#[derive(Debug, PartialEq, Eq)]
pub enum RoutingError {
    InvalidPolicy,
    UnknownBundle,
    NotEligible,
    Revoked,
}

/// Both targets must already be stable and qualified for the requested slice.
/// A bucket from 0 to 99 is supplied by the caller, which owns its stability.
pub struct Rollout<'a> {
    pub baseline: &'a str,
    pub treatment: &'a str,
    pub treatment_percent: u8,
}

pub struct Catalog {
    bundles: Vec<Bundle>,
}

impl Catalog {
    /// Reject ambiguous identifiers rather than picking the first match.
    pub fn new(bundles: Vec<Bundle>) -> Result<Self, RoutingError> {
        for (index, bundle) in bundles.iter().enumerate() {
            if bundle.digest.trim().is_empty()
                || bundle.qualified.iter().any(|slice| !slice.complete())
                || bundles[..index]
                    .iter()
                    .any(|other| other.digest == bundle.digest)
            {
                return Err(RoutingError::InvalidPolicy);
            }
        }
        Ok(Self { bundles })
    }

    fn eligible(&self, digest: &str, slice: &Eligibility) -> Result<(), RoutingError> {
        if !slice.complete() {
            return Err(RoutingError::InvalidPolicy);
        }
        let bundle = self
            .bundles
            .iter()
            .find(|bundle| bundle.digest == digest)
            .ok_or(RoutingError::UnknownBundle)?;
        if bundle.revoked {
            return Err(RoutingError::Revoked);
        }
        if bundle.channel != Channel::Stable || !bundle.qualified.contains(slice) {
            return Err(RoutingError::NotEligible);
        }
        Ok(())
    }

    /// Select for a new run only. A rejected target is never silently substituted.
    pub fn select(
        &self,
        slice: &Eligibility,
        rollout: &Rollout<'_>,
        bucket: u8,
    ) -> Result<Pin, RoutingError> {
        if bucket >= 100 || rollout.treatment_percent > 100 {
            return Err(RoutingError::InvalidPolicy);
        }
        self.eligible(rollout.baseline, slice)?;
        self.eligible(rollout.treatment, slice)?;
        let digest = if bucket < rollout.treatment_percent {
            rollout.treatment
        } else {
            rollout.baseline
        };
        Ok(Pin {
            digest: digest.to_owned(),
            eligibility: slice.clone(),
        })
    }

    /// Explicitly route future runs to an older eligible digest, never retry an operation.
    pub fn rollback_future(&self, slice: &Eligibility, digest: &str) -> Result<Pin, RoutingError> {
        self.eligible(digest, slice)?;
        Ok(Pin {
            digest: digest.to_owned(),
            eligibility: slice.clone(),
        })
    }

    /// Recovery uses the original pin and rechecks current eligibility and revocation.
    pub fn check_resume(&self, pin: &Pin) -> Result<(), RoutingError> {
        self.eligible(&pin.digest, &pin.eligibility)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn slice() -> Eligibility {
        Eligibility {
            engine: "codex".into(),
            platform: "mac-arm64".into(),
            host_contract: "1".into(),
            authentication: "api".into(),
            permission_profile: "readonly".into(),
            state_schema: "1".into(),
        }
    }
    fn bundle(
        digest: &str,
        channel: Channel,
        qualified: Vec<Eligibility>,
        revoked: bool,
    ) -> Bundle {
        Bundle {
            digest: digest.into(),
            channel,
            qualified,
            revoked,
        }
    }
    fn catalog() -> Catalog {
        Catalog::new(vec![
            bundle("a", Channel::Stable, vec![slice()], false),
            bundle("b", Channel::Stable, vec![slice()], false),
        ])
        .unwrap()
    }

    #[test]
    fn cohort_boundaries_are_deterministic_and_existing_pins_do_not_follow_new_routes() {
        let c = catalog();
        let ten = Rollout {
            baseline: "a",
            treatment: "b",
            treatment_percent: 10,
        };
        let old = c.select(&slice(), &ten, 10).unwrap();
        assert_eq!(old.digest, "a");
        assert_eq!(c.select(&slice(), &ten, 9).unwrap().digest, "b");
        assert_eq!(c.select(&slice(), &ten, 9), c.select(&slice(), &ten, 9));
        let zero = Rollout {
            treatment_percent: 0,
            ..ten
        };
        assert_eq!(c.select(&slice(), &zero, 0).unwrap().digest, "a");
        let all = Rollout {
            treatment_percent: 100,
            ..zero
        };
        assert_eq!(c.select(&slice(), &all, 99).unwrap().digest, "b");
        assert_eq!(old.digest, "a");
        assert_eq!(c.check_resume(&old), Ok(()));
        assert_eq!(c.rollback_future(&slice(), "a").unwrap().digest, "a");
        assert_eq!(
            c.select(&slice(), &all, 100),
            Err(RoutingError::InvalidPolicy)
        );
        assert_eq!(
            c.select(
                &slice(),
                &Rollout {
                    treatment_percent: 101,
                    ..all
                },
                0
            ),
            Err(RoutingError::InvalidPolicy)
        );
    }

    #[test]
    fn all_eligibility_axes_must_match_and_candidate_never_routes() {
        let c = catalog();
        let policy = Rollout {
            baseline: "a",
            treatment: "b",
            treatment_percent: 0,
        };
        for changed in [
            Eligibility {
                engine: "claude".into(),
                ..slice()
            },
            Eligibility {
                platform: "linux".into(),
                ..slice()
            },
            Eligibility {
                host_contract: "2".into(),
                ..slice()
            },
            Eligibility {
                authentication: "subscription".into(),
                ..slice()
            },
            Eligibility {
                permission_profile: "write".into(),
                ..slice()
            },
            Eligibility {
                state_schema: "2".into(),
                ..slice()
            },
        ] {
            assert_eq!(
                c.select(&changed, &policy, 99),
                Err(RoutingError::NotEligible)
            );
        }
        let candidate = Catalog::new(vec![
            bundle("a", Channel::Stable, vec![slice()], false),
            bundle("b", Channel::Candidate, vec![slice()], false),
        ])
        .unwrap();
        assert_eq!(
            candidate.select(&slice(), &policy, 99),
            Err(RoutingError::NotEligible)
        );
        assert_eq!(
            candidate.rollback_future(&slice(), "b"),
            Err(RoutingError::NotEligible)
        );
    }

    #[test]
    fn revocation_fences_new_and_resume_without_changing_original_pin() {
        let pin = catalog().rollback_future(&slice(), "b").unwrap();
        let revoked = Catalog::new(vec![
            bundle("a", Channel::Stable, vec![slice()], false),
            bundle("b", Channel::Stable, vec![slice()], true),
        ])
        .unwrap();
        assert_eq!(revoked.check_resume(&pin), Err(RoutingError::Revoked));
        assert_eq!(pin.digest, "b");
        assert_eq!(
            revoked.rollback_future(&slice(), "b"),
            Err(RoutingError::Revoked)
        );
        assert_eq!(revoked.rollback_future(&slice(), "a").unwrap().digest, "a");
        assert_eq!(
            revoked.rollback_future(&slice(), "missing"),
            Err(RoutingError::UnknownBundle)
        );
        assert_eq!(
            revoked.select(
                &slice(),
                &Rollout {
                    baseline: "a",
                    treatment: "b",
                    treatment_percent: 100
                },
                0
            ),
            Err(RoutingError::Revoked)
        );
    }

    #[test]
    fn rejects_duplicate_or_empty_digest() {
        assert!(matches!(
            Catalog::new(vec![bundle("", Channel::Stable, vec![], false)]),
            Err(RoutingError::InvalidPolicy)
        ));
        assert!(matches!(
            Catalog::new(vec![
                bundle("a", Channel::Stable, vec![], false),
                bundle("a", Channel::Candidate, vec![], true)
            ]),
            Err(RoutingError::InvalidPolicy)
        ));
        let incomplete = Eligibility {
            authentication: " ".into(),
            ..slice()
        };
        assert_eq!(
            catalog().rollback_future(&incomplete, "a"),
            Err(RoutingError::InvalidPolicy)
        );
    }
}

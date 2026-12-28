//! Declares the upstream of a reviewed service as a system entry (Story 16.7, ADR 0036).

use std::sync::Arc;

use iam_domain::{DecisionEffect, IamUnitOfWork, UpstreamFields, UpstreamRepository};
use shared_domain::{Clock, Command, CommandHandler, UuidGenerator};

use super::system_upstream::SystemUpstreamWriter;
use crate::error::IamError;

/// The command that brings the upstream `fields` to its reviewed state as `system:bootstrap`; it
/// returns no data.
#[derive(Debug, Clone)]
pub struct SeedServiceUpstreamCommand {
    /// The name and the settings of the upstream.
    pub fields: UpstreamFields,
    /// The Kubernetes namespace IAM runs in, which no upstream of a service may name.
    pub iam_namespace: Option<String>,
}

impl Command for SeedServiceUpstreamCommand {
    type Error = IamError;
    const NAME: &'static str = "SeedServiceUpstreamCommand";
}

/// Handles [`SeedServiceUpstreamCommand`].
///
/// The upstream ends as a system entry with exactly the reviewed settings, so the API refuses to
/// change it (409 `system_entry`): it is inserted when absent, updated when a setting or the
/// system flag differs, and left alone otherwise. An upstream of that name that serves another
/// catalogue service was made by hand for something else, so it refuses the command with
/// [`IamError::SeedConflict`]. The caller serializes concurrent runs.
#[derive(Debug)]
pub struct SeedServiceUpstreamCommandHandler {
    upstreams: Arc<dyn UpstreamRepository>,
    unit_of_work: Arc<dyn IamUnitOfWork>,
    clock: Arc<dyn Clock>,
    uuid_generator: Arc<dyn UuidGenerator>,
}

impl SeedServiceUpstreamCommandHandler {
    /// A handler over the upstream repository, the unit of work, the clock and the identifier
    /// source.
    #[must_use]
    pub const fn new(
        upstreams: Arc<dyn UpstreamRepository>,
        unit_of_work: Arc<dyn IamUnitOfWork>,
        clock: Arc<dyn Clock>,
        uuid_generator: Arc<dyn UuidGenerator>,
    ) -> Self {
        Self {
            upstreams,
            unit_of_work,
            clock,
            uuid_generator,
        }
    }

    async fn seed(&self, command: SeedServiceUpstreamCommand) -> Result<(), IamError> {
        let SeedServiceUpstreamCommand {
            fields,
            iam_namespace,
        } = command;
        fields
            .settings()
            .check_namespace(iam_namespace.as_deref())
            .map_err(|error| vec![error])?;
        let writer = SystemUpstreamWriter {
            unit_of_work: self.unit_of_work.as_ref(),
            clock: self.clock.as_ref(),
            uuid_generator: self.uuid_generator.as_ref(),
        };
        let Some(stored) = self.upstreams.find_by_name(fields.name()).await? else {
            writer.insert(fields, DecisionEffect::Affected).await?;
            return Ok(());
        };
        let before = stored.parts();
        if before.settings.catalog_service() != fields.settings().catalog_service() {
            return Err(IamError::SeedConflict(format!(
                "upstream {} ({})",
                before.name, before.id
            )));
        }
        if before.system && before.settings == *fields.settings() {
            return Ok(());
        }
        writer
            .update(stored, fields, DecisionEffect::Affected)
            .await
    }
}

#[async_trait::async_trait]
impl CommandHandler<SeedServiceUpstreamCommand> for SeedServiceUpstreamCommandHandler {
    async fn handle(&self, command: SeedServiceUpstreamCommand) -> Result<(), IamError> {
        self.seed(command).await
    }
}

#[cfg(test)]
mod tests;

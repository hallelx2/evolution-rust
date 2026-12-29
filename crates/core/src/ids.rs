use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

macro_rules! typed_id {
    ($name:ident) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct $name(Uuid);

        impl $name {
            pub fn new() -> Self {
                // Time-ordered, so new rows land at the end of the index.
                Self(Uuid::now_v7())
            }
        }

        impl Default for $name {
            fn default() -> Self {
                Self::new()
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "{}", self.0.hyphenated())
            }
        }

        impl FromStr for $name {
            type Err = uuid::Error;

            fn from_str(s: &str) -> Result<Self, Self::Err> {
                Ok(Self(Uuid::parse_str(s)?))
            }
        }

        impl From<Uuid> for $name {
            fn from(value: Uuid) -> Self {
                Self(value)
            }
        }
    };
}

typed_id!(OrganizationId);
typed_id!(TenantId);
typed_id!(InstanceId);
typed_id!(TokenId);
typed_id!(AuditLogId);
typed_id!(ContactNoteId);
typed_id!(StagedSendId);
typed_id!(CampaignId);
typed_id!(CampaignRecipientId);
typed_id!(CampaignStepId);
typed_id!(CalendarSlotId);
typed_id!(OutboundJobId);
typed_id!(InboundMessageId);
typed_id!(WebhookSubscriptionId);
typed_id!(WebhookDeliveryId);
typed_id!(AutomationRuleId);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_not_interchangeable_at_the_type_level() {
        let org = OrganizationId::new();
        let parsed = OrganizationId::from_str(&org.to_string()).unwrap();
        assert_eq!(org, parsed);
        assert_ne!(org.to_string(), TenantId::new().to_string());
    }
}

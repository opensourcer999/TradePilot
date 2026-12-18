//! The state TWS reports for an order (`orderStatus`).

use std::fmt;

/// The state of an order as TWS names it in `orderStatus`. The values are those of the IB API (`EWrapper.orderStatus`:
/// "Possible values include" `PendingSubmit`, `PendingCancel`, `PreSubmitted`, `Submitted`, `Cancelled`, `Filled`, `Inactive`),
/// plus `ApiCancelled`. The list is not closed: any other text is kept as it came (`Other`), never taken for one of these.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OrderState {
    /// Sent, not yet confirmed by the order destination.
    PendingSubmit,
    /// A cancel was sent, not yet confirmed; a fill can still come.
    PendingCancel,
    /// A simulated order type accepted by IB, waiting for its election.
    PreSubmitted,
    /// Accepted at the order destination and working.
    Submitted,
    /// Cancelled through the API.
    ApiCancelled,
    /// The rest of the order is confirmed cancelled (also when IB or the destination rejected it).
    Cancelled,
    /// Completely filled.
    Filled,
    /// Accepted, but not active at the moment.
    Inactive,
    /// A text that is none of the above, as TWS sent it.
    Other(String),
}

impl OrderState {
    /// The known states, for reading a text.
    const KNOWN: [Self; 8] =
        [Self::PendingSubmit, Self::PendingCancel, Self::PreSubmitted, Self::Submitted, Self::ApiCancelled, Self::Cancelled, Self::Filled, Self::Inactive];

    /// The state TWS's text `text` stands for (exact, as TWS writes it).
    #[must_use]
    pub fn parse(text: &str) -> Self {
        Self::KNOWN.into_iter().find(|state| state.as_str() == text).unwrap_or_else(|| Self::Other(text.to_string()))
    }

    /// The text TWS uses for this state.
    #[must_use]
    pub fn as_str(&self) -> &str {
        match self {
            Self::PendingSubmit => "PendingSubmit",
            Self::PendingCancel => "PendingCancel",
            Self::PreSubmitted => "PreSubmitted",
            Self::Submitted => "Submitted",
            Self::ApiCancelled => "ApiCancelled",
            Self::Cancelled => "Cancelled",
            Self::Filled => "Filled",
            Self::Inactive => "Inactive",
            Self::Other(text) => text,
        }
    }

    /// Whether the order is over and is not touched again: filled, cancelled or inactive.
    #[must_use]
    pub fn is_final(&self) -> bool {
        matches!(self, Self::Filled | Self::Cancelled | Self::ApiCancelled | Self::Inactive)
    }

    /// Whether the order is completely filled.
    #[must_use]
    pub fn is_filled(&self) -> bool {
        *self == Self::Filled
    }
}

impl From<&str> for OrderState {
    fn from(text: &str) -> Self {
        Self::parse(text)
    }
}

impl From<String> for OrderState {
    fn from(text: String) -> Self {
        Self::parse(&text)
    }
}

impl fmt::Display for OrderState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::OrderState;

    #[test]
    fn every_known_state_reads_back_and_an_unknown_text_is_kept_as_it_came() {
        for state in OrderState::KNOWN {
            assert_eq!(OrderState::parse(state.as_str()), state);
        }
        assert_eq!(OrderState::parse("filled"), OrderState::Other("filled".to_string()), "TWS's names are exact");
        assert_eq!(OrderState::parse("ApiPending").to_string(), "ApiPending");
        assert!(!OrderState::parse("ApiPending").is_final(), "an unknown state is not taken for an ended one");
        let finals: Vec<&str> = OrderState::KNOWN.iter().filter(|s| s.is_final()).map(OrderState::as_str).collect();
        assert_eq!(finals, ["ApiCancelled", "Cancelled", "Filled", "Inactive"]);
    }
}

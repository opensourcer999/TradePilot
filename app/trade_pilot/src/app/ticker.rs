//! The price in the top bar: the symbol chosen under Settings > Market Data > Dashboard Ticker Display.

use super::{bar_separator, muted_text, App, RichText, ORANGE_WARN};
use eframe::egui;

/// What the top bar shows for the chosen price symbol: `None` (or `-`, or SPX) keeps SPX.
pub(super) fn chosen_price_symbol(setting: &str) -> Option<&str> {
    let symbol = setting.trim();
    (!symbol.is_empty() && symbol != "-" && !symbol.eq_ignore_ascii_case("SPX")).then_some(symbol)
}

impl App {
    /// The price item of the top bar when it is not SPX: the symbol chosen in the settings. False when none is chosen, and the top
    /// bar shows SPX as it comes from TWS. `frozen` colours the price orange.
    pub(super) fn other_price_item(&self, ui: &mut egui::Ui, frozen: bool) -> bool {
        let Some(symbol) = chosen_price_symbol(&self.engine.settings.ticker_price_symbol) else { return false };
        if let Some(price) = self.engine.chains.price(symbol) {
            bar_separator(ui);
            ui.scope(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                ui.label(RichText::new(symbol).color(muted_text()).size(13.0));
                let color = if frozen { ORANGE_WARN } else { crate::widgets::READOUT_TEXT };
                crate::widgets::price_readout(ui, &format!("{price:.2}"), color);
            });
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::chosen_price_symbol;

    #[test]
    fn spx_or_no_choice_keeps_spx_in_the_top_bar() {
        assert_eq!(chosen_price_symbol(""), None);
        assert_eq!(chosen_price_symbol("-"), None);
        assert_eq!(chosen_price_symbol("spx"), None);
        assert_eq!(chosen_price_symbol(" RUT "), Some("RUT"));
    }
}

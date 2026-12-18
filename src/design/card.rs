//! Surfaces in a page (shadcn's `Card`, `CardHeader`, `CardContent`, `CardFooter`, `Item`, `Separator`).
//!
//! ```ignore
//! Card::new("prefs").child(row).child(Separator::new()).child(row)   // a list of settings: the rows pad themselves
//! Card::new("plan").padded().child(CardHeader::new("Pro").description("For teams")).child(CardContent::new().child(body))
//! ```

use super::base::{element, label, under};
use super::{color, geo, shadow};
use gpui::prelude::FluentBuilder;
use gpui::*;

/// A card in a page (`Card`: `card`, `rounded-xl`) on affectUI's frame edge (`shadow::frame`): a
/// group of settings, a tile. It doesn't float, so no drop beyond 1–2pt. Children lay out as the
/// caller says (a column by default). Bare, it is a list's shell, as shadcn's `Card className="py-0
/// gap-0"` round `Item`s, which pad themselves; `padded()` is shadcn's own card, `py-6 gap-6`
/// (`small()`: `size="sm"`, 16), for `CardHeader` / `CardContent` / `CardFooter`.
#[derive(IntoElement)]
pub struct Card { base: Stateful<Div>, pad: Option<f32> }
element!(Card, parent);
impl Card {
    pub fn new(id: impl Into<ElementId>) -> Self { Card { base: div().id(id), pad: None } }
    /// shadcn's spacing, `--card-spacing` 24 above, below and between the parts.
    pub fn padded(mut self) -> Self { self.pad = Some(CARD_SPACING); self }
    /// `size="sm"`: the spacing 16 (give the parts `small()` too).
    pub fn small(mut self) -> Self { self.pad = Some(CARD_SPACING_SM); self }
}
/// `--card-spacing`: `spacing(6)`, `spacing(4)` at `size="sm"`.
pub const CARD_SPACING: f32 = 24.;
pub const CARD_SPACING_SM: f32 = 16.;
impl RenderOnce for Card {
    fn render(self, window: &mut Window, _: &mut App) -> impl IntoElement {
        let g = geo();
        if crate::theme::compact(f32::from(window.viewport_size().width)) {
            let d = under(self.base, |d| d.bg(super::mobile::tone::row()).rounded(px(super::mobile::GROUP_R)).flex().flex_col()
                .text_size(px(17.)).text_color(super::mobile::tone::title()));
            return super::base::Raised(d.into_any_element());
        }
        let pad = self.pad;
        let d = under(self.base, |d| d.bg(color::card()).rounded(px(g.card_r)).shadow(shadow::frame()).flex().flex_col()
            .text_size(px(g.text)).text_color(color::foreground()).when_some(pad, |d, p| d.py(px(p)).gap(px(p))));
        super::base::Raised(d.into_any_element())
    }
}

/// A padded card's head (`CardHeader` `gap-1 px-(--card-spacing)`: `CardTitle` `text-base
/// leading-normal font-medium`, text-sm at `size="sm"`; `CardDescription` text-sm `muted-foreground`).
#[derive(IntoElement)]
pub struct CardHeader { base: Div, title: SharedString, description: Option<SharedString>, small: bool }
impl Styled for CardHeader { fn style(&mut self) -> &mut StyleRefinement { self.base.style() } }
impl CardHeader {
    pub fn new(title: impl Into<SharedString>) -> Self { CardHeader { base: div(), title: title.into(), description: None, small: false } }
    pub fn description(mut self, s: impl Into<SharedString>) -> Self { self.description = Some(s.into()); self }
    pub fn small(mut self) -> Self { self.small = true; self }
}
impl RenderOnce for CardHeader {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        let g = geo();
        let (pad, title) = if self.small { (CARD_SPACING_SM, g.text) } else { (CARD_SPACING, 16.) };
        let mut d = self.base;
        let caller = std::mem::take(d.style());
        let mut d = d.w_full().px(px(pad)).flex().flex_col().gap(px(4.))
            .child(div().text_size(px(title)).line_height(px(title * 1.5)).font_weight(FontWeight::MEDIUM).text_color(color::foreground()).child(crate::design::ui_text::ui_para(self.title)))
            .when_some(self.description, |d, s| d.child(div().text_size(px(g.text)).line_height(px(super::text::SM_LINE)).text_color(color::muted_foreground()).child(crate::design::ui_text::ui_para(s))));
        d.style().refine(&caller);
        d
    }
}

/// A padded card's body (`CardContent` `px-(--card-spacing)`) or foot (`CardFooter`: the same, a row,
/// `items-center`).
#[derive(IntoElement)]
pub struct CardContent { base: Div, small: bool, footer: bool }
pub type CardFooter = CardContent;
impl Styled for CardContent { fn style(&mut self) -> &mut StyleRefinement { self.base.style() } }
impl ParentElement for CardContent { fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) { self.base.extend(elements) } }
impl CardContent {
    pub fn new() -> Self { CardContent { base: div(), small: false, footer: false } }
    /// `CardFooter`: a row of actions.
    pub fn footer() -> Self { CardContent { base: div(), small: false, footer: true } }
    pub fn small(mut self) -> Self { self.small = true; self }
}
impl Default for CardContent { fn default() -> Self { Self::new() } }
impl RenderOnce for CardContent {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        let mut d = self.base;
        let caller = std::mem::take(d.style());
        let mut d = d.w_full().px(px(if self.small { CARD_SPACING_SM } else { CARD_SPACING })).when(self.footer, |d| d.flex().items_center());
        d.style().refine(&caller);
        d
    }
}

/// A rule in a page or a card (`Separator`: 1pt `border`), across by default; `vertical()` stands
/// it up (in a toolbar).
#[derive(IntoElement)]
pub struct Separator { base: Div, vertical: bool }
impl Styled for Separator { fn style(&mut self) -> &mut StyleRefinement { self.base.style() } }
impl Default for Separator { fn default() -> Self { Self::new() } }
impl Separator {
    pub fn new() -> Self { Separator { base: div(), vertical: false } }
    pub fn vertical(mut self) -> Self { self.vertical = true; self }
}
impl RenderOnce for Separator {
    fn render(self, window: &mut Window, _: &mut App) -> impl IntoElement {
        let mut d = self.base;
        let caller = std::mem::take(d.style());
        let compact = !self.vertical && crate::theme::compact(f32::from(window.viewport_size().width));
        let mut d = if compact {
            d.flex_none().mx(px(super::mobile::ROW_PX)).h(px(0.5)).bg(super::mobile::tone::hairline())
        } else {
            d.flex_none().bg(color::border()).when(self.vertical, |d| d.w(px(1.)).h_full()).when(!self.vertical, |d| d.h(px(1.)).w_full())
        };
        d.style().refine(&caller);
        d
    }
}

/// A line in a card (shadcn's `Item`, size default: px-4 py-3.5, gap-3.5; `ItemContent` gap-1 holding
/// `ItemTitle`, text-sm `leading-snug`, and `ItemDescription`, text-sm `leading-normal`
/// `muted-foreground`; `ItemActions` gap-2): the control on the right, a wrapped one 14 under the
/// words (`flex-wrap gap-3.5`).
///
/// On a phone the description would be squeezed into a sliver beside the control, so the
/// control sits on the title's line and the description runs the card's width below, a size
/// down, as Android's and iOS's settings set it. A `wide` control (a field, a long track, a
/// long button) takes a line of its own under the description instead.
#[derive(IntoElement)]
pub struct Item { base: Div, title: SharedString, description: Option<SharedString>, actions: Vec<AnyElement>, wide: bool }
impl Styled for Item { fn style(&mut self) -> &mut StyleRefinement { self.base.style() } }
impl ParentElement for Item { fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) { self.actions.extend(elements) } }
impl Item {
    pub fn stacked(self, _on: bool) -> Self { self }
    pub fn new(title: impl Into<SharedString>) -> Self { Item { base: div(), title: title.into(), description: None, actions: vec![], wide: false } }
    pub fn description(mut self, s: Option<impl Into<SharedString>>) -> Self { self.description = s.map(Into::into); self }
    /// On a phone, the control goes on its own line, the row's full width.
    pub fn wide(mut self, on: bool) -> Self { self.wide = on; self }
}
impl RenderOnce for Item {
    fn render(self, window: &mut Window, _: &mut App) -> impl IntoElement {
        let g = geo();
        let Item { base: mut d, title, description, actions, wide } = self;
        let caller = std::mem::take(d.style());
        if crate::theme::compact(f32::from(window.viewport_size().width)) {
            let t17 = crate::platform::text(17.);
            let t15 = crate::platform::text(15.);
            let title = div().text_size(px(t17)).line_height(px(t17 + 5.)).text_color(super::mobile::tone::title()).child(label(title));
            let about = description.map(|s| div().w_full().text_size(px(t15)).line_height(px(t15 + 5.)).text_color(super::mobile::tone::caption()).child(crate::ui::ui_para(s)));
            let has_actions = !actions.is_empty();
            let actions = div().flex().items_center().gap(px(8.)).children(actions);
            let mut d = d.w_full().px(px(super::mobile::ROW_PX)).py(px(14.)).flex();
            d = if wide {
                d.flex_col().gap(px(6.)).child(title).children(about).when(has_actions, |d| d.child(actions.w_full().mt(px(4.))))
            } else {
                d.items_center().justify_between().gap(px(12.))
                    .child(div().flex_1().min_w_0().flex().flex_col().gap(px(4.)).child(title).children(about))
                    .when(has_actions, |d| d.child(actions.flex_none()))
            };
            d.style().refine(&caller);
            return d
        }
        // The text holds 200pt before its control: a control too wide for the rest goes under it,
        // left-aligned, rather than squeezing it a letter to a line (#624).
        let mut d = d.w_full().px(px(g.item_px)).py(px(g.item_py)).flex().flex_wrap().items_center().justify_between().gap(px(14.))
            .child(div().flex_grow(1.).flex_shrink(1.).flex_basis(px(200.)).min_w_0().flex().flex_col().gap(px(4.))
                .child(div().text_size(px(g.text)).line_height(px(g.text * 1.375)).text_color(color::foreground()).truncate().child(label(title)))
                .when_some(description, |d, s| d.child(div().text_size(px(g.text)).line_height(px(g.text * 1.5)).text_color(color::muted_foreground()).child(crate::design::ui_text::ui_para(s)))))
            .child(div().flex_none().max_w_full().flex().items_center().gap(px(8.)).children(actions));
        d.style().refine(&caller);
        d
    }
}

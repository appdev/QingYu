//! Embeddable element helpers (pure data/card helpers live in `fdl_document::board::embeddable`).

pub use fdl_document::board::embeddable::*;

use super::actions::ActionResult;
use super::app_state::AppState;
use super::history::CaptureUpdateAction;
use super::mutate::new_element_with;
use super::types::Element;
use super::utils::normalize_link;

/// The link editor's submit on an embed (`handleSubmit`): an empty link
/// removes it; one that can't embed is set all the same (a toast says
/// so); one that can is set, a video's box taking its aspect ratio.
pub fn action_set_embed_link(elements: &[Element], a: &AppState, element_id: &str, raw: &str) -> (ActionResult, Option<EmbedToast>) {
    let link = Some(normalize_link(raw)).filter(|l| !l.is_empty());
    let mut toast = None;
    let next = elements.iter().map(|e| {
        if e.id != element_id { return e.clone(); }
        let Some(link) = link.clone() else { return new_element_with(e, |n| n.link = None, false) };
        if !embeddable_url_validator(Some(&link)) {
            toast = Some(EmbedToast::UnableToEmbed);
            return new_element_with(e, |n| n.link = Some(link.clone()), false);
        }
        let embed = get_embed_link(Some(&link));
        if embed.as_ref().is_some_and(|l| l.error) { toast = Some(EmbedToast::UnrecognizedLinkFormat); }
        let ar = embed.as_ref().map_or(1., |l| l.intrinsic_size.0 / l.intrinsic_size.1);
        let video = embed.as_ref().is_some_and(|l| l.ty == EmbedType::Video);
        let (w, h) = (e.width, e.height);
        let (nw, nh) = if video { if w > h { (w, w / ar) } else { (h * ar, h) } } else { (w, h) };
        new_element_with(e, |n| { n.link = Some(link.clone()); n.width = nw; n.height = nh; }, false)
    }).collect();
    (ActionResult::new(Some(next), Some(a.clone()), CaptureUpdateAction::Immediately), toast)
}

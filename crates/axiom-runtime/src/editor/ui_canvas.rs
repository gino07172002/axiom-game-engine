//! What the canvas of the UI Editor shows: the document as the game draws it
//! ([`ContentHud`]), scaled into the tab, and the name tags as the game draws them. The panels
//! draw it, with the panels' fonts and pictures.
use super::canvas::CanvasCell;
use super::panel::{Image, Images};
use crate::{
    bound_ui::PreparedImage,
    content_hud::{draws_image, straight_alpha, ContentHud, HudInput},
    gameplay::Gameplay,
    marks::{Marks, Painter},
    nameplate::{self, Nameplate},
    ui_effects::EffectVisuals,
};
use anyhow::{bail, Result};
use axiom_core::gameplay::CompiledGameplay;
use axiom_ui::{DisplayCmd, FontSystem, ResourceHandle};
use axiom_ui_axiom_adapter::LayoutObservation;
use std::sync::Arc;

/// First numbers of the pictures of the HUD and of the name tags, apart from those the panels
/// give out themselves ([`Images::add`]).
const HUD_PICTURES: u32 = 1 << 24;
const TAG_PICTURES: u32 = 2 << 24;

/// Drawing commands made elsewhere. Another one is another picture, whatever is in it.
#[derive(Clone, Debug, Default)]
pub(super) struct Scene(pub Arc<Vec<DisplayCmd>>);

impl PartialEq for Scene {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

/// Pictures of the content on the renderer of the panels.
#[derive(Default)]
struct Pictures(Vec<Image>);

impl Pictures {
    /// Adds those of `all` that `commands` draw, each once, and lets go of the others.
    fn follow(
        &mut self,
        images: &Images,
        all: &[(ResourceHandle, Arc<PreparedImage>)],
        commands: &[DisplayCmd],
    ) {
        let drawn = |handle| draws_image(commands, handle);
        self.0.retain(|kept| {
            let listed = all.iter().any(|(handle, _)| *handle == kept.handle());
            images.has(kept) && listed && drawn(kept.handle())
        });
        for (handle, image) in all {
            if self.0.iter().any(|kept| kept.handle() == *handle) || !drawn(*handle) {
                continue;
            }
            let [w, h] = image.image.size.map(|v| v as u32);
            let rgba = straight_alpha(image);
            self.0.push(images.add_as(*handle, [w, h], rgba));
        }
    }
}

pub(super) struct HudCanvas {
    hud: Option<ContentHud>,
    /// This document at this size cannot be drawn, and why: it is not tried every frame.
    failed: Option<(Arc<CompiledGameplay>, [f32; 2], String)>,
    #[cfg(test)]
    pub tries: usize,
    /// The lowering `scene` was taken from.
    lowered: u64,
    pub scene: Scene,
    pictures: Pictures,
    tags: Marks,
    pub tag_scene: Scene,
    tag_pictures: Pictures,
    /// The document; what is drawn over it; the row of name tags.
    pub document: CanvasCell,
    pub over: CanvasCell,
    pub row: CanvasCell,
}

impl HudCanvas {
    /// Lays the document of `g` out in a window of `size` pixels, `top` of them the host's.
    pub(super) fn lay_out(
        &mut self,
        g: &Gameplay,
        size: [f32; 2],
        input: HudInput,
        fonts: &Arc<FontSystem>,
        images: &Images,
    ) -> Result<()> {
        let new = || ContentHud::for_canvas(fonts.clone(), HUD_PICTURES);
        let hud = self.hud.get_or_insert_with(new);
        let same = |(of, at, _): &(_, _, _)| Arc::ptr_eq(of, &g.compiled) && *at == size;
        if let Some((.., why)) = self.failed.as_ref().filter(|failed| same(failed)) {
            bail!("{why}");
        }
        self.failed = None;
        #[cfg(test)]
        {
            self.tries += 1;
        }
        let [w, h] = size.map(|v| v as u32);
        if let Err(e) = hud.prepare(Some(g), w, h, 1.0, input) {
            self.failed = Some((g.compiled.clone(), size, format!("{e:#}")));
            return Err(e);
        }
        if self.lowered != hud.lowered {
            self.lowered = hud.lowered;
            self.scene = Scene(Arc::new(hud.commands().to_vec()));
        }
        (self.pictures).follow(images, hud.pictures(), &self.scene.0);
        Ok(())
    }

    /// Something in the document changes with time alone.
    pub(super) fn pulses(&self) -> bool {
        self.laid().is_some_and(|hud| hud.pulses())
    }

    /// How many pictures of the content are kept for the panels.
    #[cfg(test)]
    pub(super) fn kept(&self) -> usize {
        self.pictures.0.len() + self.tag_pictures.0.len()
    }

    /// A picture or a font of the content is another one under its old name.
    pub(super) fn reload(&mut self) {
        self.failed = None;
        if let Some(hud) = &mut self.hud {
            hud.reload();
        }
    }

    /// The HUD, while what it laid out is what shows.
    fn laid(&self) -> Option<&ContentHud> {
        self.hud.as_ref().filter(|_| self.failed.is_none())
    }

    fn observation(&self) -> Option<&LayoutObservation> {
        self.laid().and_then(|hud| hud.observation())
    }

    /// The widgets with their rectangles, in the order they are drawn.
    pub(super) fn widgets(&self) -> impl Iterator<Item = (&str, [f32; 4])> {
        let widgets = self.observation().into_iter().flat_map(|o| &o.widgets);
        widgets.map(|w| (w.id.as_str(), w.rect))
    }

    /// The same for the panels.
    pub(super) fn panels(&self) -> impl Iterator<Item = (&str, [f32; 4])> {
        let panels = self.observation().into_iter().flat_map(|o| &o.panels);
        panels.map(|p| (p.id.as_str(), p.rect))
    }

    /// Draws the name tags in a row `size` large, from `x` on. Their labels and places.
    pub(super) fn tag_row<'a>(
        &mut self,
        g: &Gameplay,
        plates: impl Iterator<Item = &'a Nameplate>,
        size: [f32; 2],
        mut x: f32,
        fonts: &FontSystem,
        images: &Images,
    ) -> Vec<(String, [f32; 4])> {
        self.tags.begin(Some(g), size);
        let mut placed = vec![];
        let mut painter = Painter {
            marks: &mut self.tags,
            fonts,
            gameplay: Some(g),
            pointer: None,
        };
        for plate in plates {
            let width = nameplate::size(&painter, Some(g), plate)[0];
            let at = [x + width * 0.5, size[1] * 0.5];
            let rect = nameplate::draw(&mut painter, Some(g), plate, at, 1.0);
            placed.push((nameplate::label(Some(g), plate).into_owned(), rect));
            x += width + 8.0;
        }
        let commands = &self.tags.list.commands;
        if *commands != *self.tag_scene.0 {
            self.tag_scene = Scene(Arc::new(commands.clone()));
        }
        (self.tag_pictures).follow(images, &self.tags.images, &self.tag_scene.0);
        placed
    }
}

impl Default for HudCanvas {
    fn default() -> Self {
        Self {
            hud: None,
            failed: None,
            #[cfg(test)]
            tries: 0,
            lowered: 0,
            scene: Scene::default(),
            pictures: Pictures::default(),
            tags: Marks::numbered(TAG_PICTURES),
            tag_scene: Scene::default(),
            tag_pictures: Pictures::default(),
            document: CanvasCell::default(),
            over: CanvasCell::default(),
            row: CanvasCell::default(),
        }
    }
}

/// What the canvas asks of the HUD besides the document.
pub(super) fn input<'a>(top: f32, time: f64, fx: Option<&'a dyn EffectVisuals>) -> HudInput<'a> {
    HudInput {
        live: true,
        top,
        time,
        fx,
        ..Default::default()
    }
}

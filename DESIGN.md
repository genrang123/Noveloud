# Noveloud Studio design

The desktop interface is implemented in [Slint](native/ui/). Start with [Studio](native/ui/studio.slint) for the main window and [shared controls](native/ui/controls.slint) for common interaction patterns. See the [Native design review](docs/noveloud-43/04-giao-dien.md) for layout, keyboard navigation and voice selection.

## Interface copy and tooltips

- Put explanations, examples, format requirements, and usage instructions in contextual tooltips. Keep them out of the visible layout, subtitles, placeholders, and idle status bars.
- Keep labels, user content, values, current status, validation errors, required disclosures, and explicit consent choices visible. Use concise wording in both Vietnamese and English.
- Provide a focusable information control beside the relevant field or heading. Allow pointer hover and keyboard access, wrap long text, and keep tooltip content out of the layout flow. A tooltip must never be the only place that identifies a charge or requests permission.

## Verification

Check [Slint layouts](native/README.md#kiểm-tra-bố-cục-slint) in the supported window sizes and test keyboard focus, text wrapping and reduced motion. The [product introduction page](docs/index.html) has its own static assets in [docs/landing/](docs/landing/).

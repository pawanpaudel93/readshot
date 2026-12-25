# Roadmap

This roadmap tracks near-term screenshot workflow gaps that are useful
for Readshot. It is not a release promise.

## Prioritized

No prioritized screenshot workflow gaps are tracked right now.

## Not yet built

- **Drag out of the editor.** A drag handle in the editor's action bar
  that drags the output straight into another app (a chat, a document,
  Finder). It needs a native drag session (`NSDraggingSession` on
  macOS). GPUI can start one with files (`external_drag_payload`), but
  `readshot-gpui` does not offer it yet, so it starts with a spike to see
  whether that works from the editor on each system. Until then
  Copy Image and Save cover the same need. If the spike fails, Readshot
  ships without it.

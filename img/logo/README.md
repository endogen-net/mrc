# MRC logo package

## Primary logo — Signal Red (original 08)

The original, selected 08 palette from the twelve palette studies. The letter paths, left-pillar overlays, spacing, and viewBox are unchanged from the approved vector artwork.

- `mrc.svg`: canonical master with a transparent background.
- `mrc-dark.svg`: identical logo on a solid black background.
- `mrc-light.svg`: identical logo on a solid white background.

Colors (letter body / left pillar):

| Letter | Body | Left pillar |
| --- | --- | --- |
| M | `#A9B6C2` | `#CF554F` |
| R | `#CF554F` | `#647585` |
| C | `#647585` | `#A9B6C2` |

## Brighter version

`brighter/` contains the same three SVG variants, using the palette of the first, brighter Signal Red concept with the lighter steel-blue C. This palette was sampled from the supplied/generated raster concept and represented as three uniform colors; it is not an original vector palette from that concept. The approved SVG geometry is retained, not traced from the raster.

| Letter | Body | Left pillar |
| --- | --- | --- |
| M | `#EAEBE9` | `#FB0103` |
| R | `#FB0103` | `#6E879E` |
| C | `#6E879E` | `#EAEBE9` |

The brighter variant is particularly suited to dark backgrounds. Its pale M has low contrast on white; use the original palette or a dark background where readability is important. White-background versions are supplied without recoloring for consistency.

## Alternatives

[The alternatives README](alternatives/README.md) records the exact colors and descriptions of the original twelve palette studies (01–12), together with the cyclic left-pillar rule and the original numbered comparison sheet. Recreate an alternative by recoloring the canonical SVG; duplicate SVG artwork is not stored. The comparison image is retained byte-for-byte.

## Repository policy

SVG is the source format. Raster logo exports are generated only when required and are not included in this package. The numbered palette comparison sheet is the sole PNG, retained for convenient visual reference.

All master logos consist solely of vector paths and rectangles. There are no external assets, fonts, gradients, or texture dependencies.

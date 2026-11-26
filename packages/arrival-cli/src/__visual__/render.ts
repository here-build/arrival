/**
 * Rasterize the SVG twin via `@resvg/resvg-js` (no browser).
 * Missing/failing → no PNG, HTML/SVG still write.
 */
export async function svgToPng(svg: string): Promise<Uint8Array | undefined> {
  try {
    const { Resvg } = await import("@resvg/resvg-js");
    return new Resvg(svg, { font: { loadSystemFonts: true } }).render().asPng();
  } catch {
    return undefined;
  }
}

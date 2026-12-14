// Share the desktop mini companion. Plasmo embeds the SVG in the extension at build time.
import cat from "data-base64:../../../../desktop/assets/mini.svg"

export function Mascot({ size = 52 }: { size?: number }) {
  return <img src={cat} alt="" width={size} height={size} draggable={false} style={{ display: "block", flexShrink: 0 }} />
}

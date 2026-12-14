import { version } from "./package.json"
import type { PlasmoCSConfig, PlasmoManifest } from "plasmo"

export const config: PlasmoCSConfig = {}

export const manifest: PlasmoManifest = {
  name: "CMspark Browser Agent",
  version,
  description: "AI-powered browser agent — read, operate tabs, use cookies, configure LLM, support skills",
}

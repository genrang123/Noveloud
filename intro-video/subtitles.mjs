import { mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { serializeSrt } from "@remotion/captions";

const language = process.argv[2] === "en" ? "en" : "vi";
/** @type {import('@remotion/captions').Caption[]} */
const cues = JSON.parse(readFileSync(`${language}.json`, "utf8"));
mkdirSync("out", { recursive: true });
writeFileSync(
  `out/StoryAudiobook.${language}.srt`,
  serializeSrt({ lines: cues.map((cue) => [cue]) }) + "\n",
);

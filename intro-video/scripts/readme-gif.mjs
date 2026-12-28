import { copyFileSync, existsSync, mkdirSync } from "node:fs";
import { spawnSync } from "node:child_process";
import { fileURLToPath } from "node:url";
import path from "node:path";

const videoRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const work = path.join(videoRoot, ".scratch", "noveloud");
const destination = path.resolve(videoRoot, "../docs/images/storyaudiobook-en.gif");
mkdirSync(work, { recursive: true });
const backup = path.join(work, "originals", "storyaudiobook-en.gif");
mkdirSync(path.dirname(backup), { recursive: true });
if (existsSync(destination) && !existsSync(backup)) copyFileSync(destination, backup);

// One readable, animated excerpt per scene; the final link stays fully visible.
const starts = [0.5, 7.1, 11.6, 16.4, 20.3, 24.7, 29.6, 34.1];
const excerpts = starts.map(
  (start, i) =>
    `[0:v]trim=start=${start}:duration=1.8,setpts=PTS-STARTPTS[v${i}]`,
);
const filter = [
  ...excerpts,
  `${starts.map((_, i) => `[v${i}]`).join("")}concat=n=8:v=1:a=0,` +
    "fps=10,scale=960:540:flags=lanczos,split[video][palette]",
  "[palette]palettegen=max_colors=96:stats_mode=diff[colors]",
  "[video][colors]paletteuse=dither=bayer:bayer_scale=4:diff_mode=rectangle[out]",
].join(";");
const temporary = path.join(work, "readme-en.gif");
const result = spawnSync(
  "ffmpeg",
  ["-v", "error", "-y", "-i", path.join(videoRoot, "out/Noveloud.en.mp4"),
    "-filter_complex", filter, "-map", "[out]", "-loop", "0", temporary],
  { stdio: "inherit" },
);
if (result.error) throw result.error;
if (result.status !== 0) process.exit(result.status ?? 1);
const optimized = path.join(work, "optimized.gif");
const compact = spawnSync(
  process.env.PYTHON || "python",
  [path.join(videoRoot, "scripts/optimize_gif.py"), temporary, optimized, "18"],
  { stdio: "inherit" },
);
if (compact.error) throw compact.error;
if (compact.status !== 0) process.exit(compact.status ?? 1);
copyFileSync(optimized, destination);
console.log(`README GIF: ${destination} (960 × 540, 14.4 seconds)`);

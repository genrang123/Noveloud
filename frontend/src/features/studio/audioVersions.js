/** Persisted audio editions; supported output languages are a separate catalog. */
export function configuredAudioLanguages(edition) {
  if (!edition || typeof edition !== "object") return [];
  const languages = [];
  const seen = new Set();
  const add = (raw) => {
    const code = typeof raw === "string" ? raw.trim().toLowerCase() : "";
    if (!code || seen.has(code)) return;
    seen.add(code);
    languages.push(code);
  };
  if (Array.isArray(edition.audio_languages)) {
    edition.audio_languages.forEach(add);
  }
  // Older detail responses still expose the selected, concrete edition.
  add(edition.language);
  return languages;
}

import { Composition } from "remotion";
import { Film } from "./Composition";

export const RemotionRoot = () => (
  <>
    <Composition
      id="StoryAudiobook"
      component={Film}
      defaultProps={{ english: false }}
      durationInFrames={1125}
      fps={30}
      width={1920}
      height={1080}
    />
    <Composition
      id="StoryAudiobookEN"
      component={Film}
      defaultProps={{ english: true }}
      durationInFrames={1125}
      fps={30}
      width={1920}
      height={1080}
    />
  </>
);

import { indexGraph, type GraphSnapshot } from "./graph-data";

self.onmessage = ({ data }: MessageEvent<{ graph: GraphSnapshot; includeUncertain: boolean }>) => {
  self.postMessage(indexGraph(data.graph, data.includeUncertain));
};

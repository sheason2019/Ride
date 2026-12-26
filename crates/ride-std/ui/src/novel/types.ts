export interface PublicCharacterView {
  id: string;
  name: string;
  role: string;
  personality: string;
  appearance: string;
  background: string;
  relationship: string;
}

export interface PublicNovelDetailView {
  id: string;
  title: string;
  genre: string;
  tagline: string;
  synopsis: string;
  pov: string;
  tone: string;
  chapter_titles: string[];
  characters: PublicCharacterView[];
  updated_at: string;
}

export interface NovelSummary {
  id: string;
  title: string;
  genre: string;
  tagline: string;
  chapter_count: number;
  character_count: number;
  save_count: number;
  updated_at: string;
}

export type ChoiceTone = 'default' | 'primary' | 'cautious' | 'insight';

export interface NovelChoice {
  id: string;
  label: string;
  hint?: string;
  tone: ChoiceTone;
}

export interface NovelFreeInput {
  enabled: boolean;
  prompt: string;
  placeholder?: string;
  max_length: number;
}

export interface NovelSaveSummary {
  save_id: string;
  novel_id: string;
  title: string;
  chapter_title: string;
  turn_count: number;
  model?: string;
  effort?: string;
  updated_at: string;
}

export interface NovelSaveState {
  novel_id: string;
  save_id: string;
  title: string;
  chapter_title: string;
  turn_count: number;
  last_presented_turn_id?: string;
  choices: NovelChoice[];
  free_input?: NovelFreeInput;
}

export type SceneRole = 'narrator' | 'player_action' | 'notice';

export interface StorySceneView {
  id: string;
  role: SceneRole;
  text: string;
  choice_label?: string;
  streaming: boolean;
}

export interface SaveSessionView {
  save: NovelSaveSummary;
  novel_title: string;
  state: NovelSaveState;
  characters: PublicCharacterView[];
  scenes: StorySceneView[];
  busy: boolean;
  status: string;
  error?: string;
  choices: NovelChoice[];
  free_input?: NovelFreeInput;
}

export interface NovelModelOption {
  name: string;
  provider: string;
  id: string;
  efforts?: string[];
}

export type NovelStreamEvent =
  | { type: 'catalog'; novels: NovelSummary[]; recent_saves: NovelSaveSummary[] }
  | {
      type: 'novel_detail';
      novel?: PublicNovelDetailView | null;
      saves: NovelSaveSummary[];
    }
  | { type: 'snapshot'; session: SaveSessionView }
  | { type: 'prose_delta'; turn_id: string; delta: string }
  | {
      type: 'turn_presented';
      state: NovelSaveState;
      choices: NovelChoice[];
      free_input?: NovelFreeInput;
    }
  | { type: 'status'; busy: boolean; status: string; error?: string };

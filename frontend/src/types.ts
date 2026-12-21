export type Kind = 'uri' | 'magnet' | 'torrent' | 'metalink';
export type Status =
  | 'scheduled'
  | 'queued'
  | 'downloading'
  | 'paused'
  | 'completed'
  | 'failed'
  | 'canceled';
export type Repeat = 'daily' | 'weekly';

export interface Job {
  id: string;
  kind: Kind;
  uris: string[] | null;
  name: string | null;
  dir: string;
  options: Record<string, unknown>;
  status: Status;
  position: number;
  scheduledAt: number | null;
  repeat: Repeat | null;
  timezone: string;
  totalLength: number;
  completedLength: number;
  errorCode: number | null;
  errorMessage: string | null;
  createdAt: number;
  startedAt: number | null;
  finishedAt: number | null;
  downloadSpeed?: number;
  uploadSpeed?: number;
  connections?: number;
  seeder?: boolean;
}

export interface Overview {
  downloadSpeed: number;
  uploadSpeed: number;
  active: number;
  waiting: number;
  stopped: number;
  queuePaused: boolean;
  aria2Connected: boolean;
}

export interface Settings {
  maxConcurrent: number;
  maxOverallDownloadLimit: number;
  maxOverallUploadLimit: number;
  seedTime: number;
  queuePaused: boolean;
}

export interface Health {
  ok: boolean;
  aria2: { connected: boolean; version: string | null };
}

export interface Snapshot {
  jobs: Job[];
  overview: Overview;
}

export interface JobsDelta {
  jobs: Job[];
  removed: string[];
}

export interface CreateJobJson {
  kind: 'uri' | 'magnet';
  uris: string[];
  dir?: string;
  options?: Record<string, unknown>;
  scheduledAt?: number;
  repeat?: Repeat;
  timezone?: string;
}

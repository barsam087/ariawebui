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
  queueId: string;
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

export interface QueueSchedule {
  startMinute: number;
  endMinute: number;
  days: number[];
  timezone: string;
}

export interface QueueStats {
  active: number;
  waiting: number;
  stopped: number;
}

export interface Queue {
  id: string;
  name: string;
  position: number;
  paused: boolean;
  maxConcurrent: number | null;
  schedule: QueueSchedule | null;
  stats: QueueStats;
  openNow: boolean;
  nextChangeAt: number | null;
  createdAt: number;
  updatedAt: number;
}

export interface SpeedRule {
  id: string;
  name: string;
  position: number;
  enabled: boolean;
  startMinute: number;
  endMinute: number;
  days: number[];
  timezone: string;
  downloadLimit: number;
  uploadLimit: number;
  stopDownloads: boolean;
  createdAt: number;
  updatedAt: number;
}

export interface EffectiveLimits {
  downloadLimit: number;
  uploadLimit: number;
  ruleId: string | null;
  stopDownloads: boolean;
}

export interface Overview {
  downloadSpeed: number;
  uploadSpeed: number;
  active: number;
  waiting: number;
  stopped: number;
  queuePaused: boolean;
  aria2Connected: boolean;
  effectiveDownloadLimit: number;
  effectiveUploadLimit: number;
  effectiveStopDownloads: boolean;
}

export interface Settings {
  maxConcurrent: number;
  maxOverallDownloadLimit: number;
  maxOverallUploadLimit: number;
  seedTime: number;
  queuePaused: boolean;
  split: number;
  maxConnectionPerServer: number;
  maxRetries: number;
}

export interface Health {
  ok: boolean;
  aria2: { connected: boolean; version: string | null };
}

export interface Snapshot {
  jobs: Job[];
  overview: Overview;
  queues: Queue[];
}

export interface JobsDelta {
  jobs: Job[];
  removed: string[];
}

export interface QueuesDelta {
  queues: Queue[];
}

export interface CreateJobJson {
  kind: 'uri' | 'magnet';
  uris: string[];
  dir?: string;
  queueId?: string;
  options?: Record<string, unknown>;
  scheduledAt?: number;
  repeat?: Repeat;
  timezone?: string;
}

export interface QueueScheduleInput {
  startMinute: number;
  endMinute: number;
  days: number[];
  timezone: string;
}

export interface CreateQueueJson {
  name: string;
  maxConcurrent?: number | null;
  schedule?: QueueScheduleInput | null;
}

export interface CreateSpeedRuleJson {
  name: string;
  enabled?: boolean;
  startMinute: number;
  endMinute: number;
  days: number[];
  timezone: string;
  downloadLimit?: number;
  uploadLimit?: number;
  stopDownloads?: boolean;
}

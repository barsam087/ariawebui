import { DAY_LABELS, localTimeZone } from '../format';

export interface ScheduleDraft {
  start: string;
  end: string;
  days: number[];
  timezone: string;
}

export const DEFAULT_TIMEZONES = [
  'UTC',
  'Europe/London',
  'Europe/Berlin',
  'Europe/Paris',
  'America/New_York',
  'America/Chicago',
  'America/Los_Angeles',
  'Asia/Tokyo',
  'Asia/Shanghai',
  'Australia/Sydney',
];

export function defaultScheduleDraft(): ScheduleDraft {
  return { start: '00:00', end: '24:00', days: [...Array(7).keys()], timezone: localTimeZone() };
}

interface ScheduleFieldsProps {
  idPrefix: string;
  value: ScheduleDraft;
  onChange: (next: ScheduleDraft) => void;
  disabled?: boolean;
}

export function ScheduleFields({ idPrefix, value, onChange, disabled }: ScheduleFieldsProps) {
  const toggleDay = (day: number) => {
    const has = value.days.includes(day);
    const days = has ? value.days.filter((d) => d !== day) : [...value.days, day].sort((a, b) => a - b);
    onChange({ ...value, days });
  };

  return (
    <div className="grid gap-3">
      <div className="grid gap-2 sm:grid-cols-2">
        <div>
          <label className="label" htmlFor={`${idPrefix}-start`}>
            Start <span className="font-normal text-muted/80">(local time, HH:MM)</span>
          </label>
          <input
            id={`${idPrefix}-start`}
            type="text"
            inputMode="numeric"
            placeholder="22:00"
            className="field font-mono text-[13px]"
            value={value.start}
            onChange={(e) => onChange({ ...value, start: e.target.value })}
            disabled={disabled}
            spellCheck={false}
          />
        </div>
        <div>
          <label className="label" htmlFor={`${idPrefix}-end`}>
            End <span className="font-normal text-muted/80">(exclusive, may wrap)</span>
          </label>
          <input
            id={`${idPrefix}-end`}
            type="text"
            inputMode="numeric"
            placeholder="02:00 or 24:00"
            className="field font-mono text-[13px]"
            value={value.end}
            onChange={(e) => onChange({ ...value, end: e.target.value })}
            disabled={disabled}
            spellCheck={false}
          />
        </div>
      </div>

      <fieldset>
        <legend className="label">Days</legend>
        <div className="flex flex-wrap gap-1.5">
          {DAY_LABELS.map((label, day) => {
            const active = value.days.includes(day);
            return (
              <label
                key={day}
                className={`inline-flex cursor-pointer items-center gap-1.5 rounded-[3px] border px-2 py-1 text-xs font-semibold transition-colors ${
                  active
                    ? 'border-cobalt bg-cobalt text-[#04141a]'
                    : 'border-line-strong bg-sheet text-muted hover:border-ink hover:text-ink'
                }`}
              >
                <input
                  type="checkbox"
                  className="sr-only"
                  checked={active}
                  onChange={() => toggleDay(day)}
                  disabled={disabled}
                />
                {label}
              </label>
            );
          })}
        </div>
        <p className="mt-1.5 text-[11px] leading-4 text-muted">
          For windows that cross midnight (start &gt; end), the day list refers to the start day.
        </p>
      </fieldset>

      <div>
        <label className="label" htmlFor={`${idPrefix}-tz`}>
          Timezone <span className="font-normal text-muted/80">(IANA, e.g. Europe/Berlin)</span>
        </label>
        <input
          id={`${idPrefix}-tz`}
          type="text"
          list="ariawebui-timezones"
          className="field font-mono text-[13px]"
          value={value.timezone}
          onChange={(e) => onChange({ ...value, timezone: e.target.value })}
          disabled={disabled}
          spellCheck={false}
          autoComplete="off"
        />
      </div>
    </div>
  );
}

export function TimezoneDatalist() {
  return (
    <datalist id="ariawebui-timezones">
      {DEFAULT_TIMEZONES.map((tz) => (
        <option key={tz} value={tz} />
      ))}
    </datalist>
  );
}

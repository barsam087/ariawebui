import { useState } from 'react';
import { Gauge, Settings } from 'lucide-react';
import { BandwidthTab } from './BandwidthTab';
import { Modal } from './Modal';
import { SettingsTab } from './SettingsTab';

type SettingsPane = 'general' | 'bandwidth';

interface SettingsDialogProps {
  open: boolean;
  onClose: () => void;
}

export function SettingsDialog({ open, onClose }: SettingsDialogProps) {
  const [pane, setPane] = useState<SettingsPane>('general');

  return (
    <Modal
      open={open}
      onClose={onClose}
      title="Settings"
      description="Global limits, seeding and time-of-day bandwidth rules. Changes apply live."
      icon={<Settings className="h-4.5 w-4.5" aria-hidden="true" />}
      size="3xl"
    >
      <div role="tablist" aria-label="Settings sections" className="flex gap-1 border-b border-line px-4 pt-2 sm:px-5">
        <button
          type="button"
          role="tab"
          aria-selected={pane === 'general'}
          onClick={() => setPane('general')}
          className={`-mb-px inline-flex cursor-pointer items-center gap-2 border-b-2 px-3.5 py-2.5 text-[13px] leading-5 font-semibold transition-colors focus-visible:outline-2 focus-visible:outline-offset-[-2px] focus-visible:outline-cobalt ${
            pane === 'general'
              ? 'border-cobalt text-ink'
              : 'border-transparent text-muted hover:border-line-strong hover:text-ink'
          }`}
        >
          <Settings className="h-3.5 w-3.5" aria-hidden="true" />
          General
        </button>
        <button
          type="button"
          role="tab"
          aria-selected={pane === 'bandwidth'}
          onClick={() => setPane('bandwidth')}
          className={`-mb-px inline-flex cursor-pointer items-center gap-2 border-b-2 px-3.5 py-2.5 text-[13px] leading-5 font-semibold transition-colors focus-visible:outline-2 focus-visible:outline-offset-[-2px] focus-visible:outline-cobalt ${
            pane === 'bandwidth'
              ? 'border-cobalt text-ink'
              : 'border-transparent text-muted hover:border-line-strong hover:text-ink'
          }`}
        >
          <Gauge className="h-3.5 w-3.5" aria-hidden="true" />
          Bandwidth rules
        </button>
      </div>
      <div role="tabpanel">
        {pane === 'general' ? <SettingsTab /> : <BandwidthTab />}
      </div>
    </Modal>
  );
}

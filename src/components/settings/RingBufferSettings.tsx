import React from "react";
import { useTranslation } from "react-i18next";
import { ToggleSwitch } from "../ui/ToggleSwitch";
import { ShortcutInput } from "./ShortcutInput";
import { useSettings } from "../../hooks/useSettings";
import { platform } from "@tauri-apps/plugin-os";

interface RingBufferSettingsProps {
  descriptionMode?: "inline" | "tooltip";
  grouped?: boolean;
}

export const RingBufferSettings: React.FC<RingBufferSettingsProps> = React.memo(
  ({ descriptionMode = "tooltip", grouped = false }) => {
    const { t } = useTranslation();
    const { getSetting, updateSetting, isUpdating } = useSettings();

    const enabled = getSetting("ring_buffer_enabled") || false;
    const duration = getSetting("ring_buffer_duration_minutes") ?? 5;
    const systemAudio = getSetting("ring_buffer_system_audio") || false;
    const isLinux = platform() === "linux";

    return (
      <>
        <ToggleSwitch
          checked={enabled}
          onChange={(val) => updateSetting("ring_buffer_enabled", val)}
          isUpdating={isUpdating("ring_buffer_enabled")}
          label={t("settings.debug.ringBuffer.label")}
          description={t("settings.debug.ringBuffer.description")}
          descriptionMode={descriptionMode}
          grouped={grouped}
        />
        {enabled && (
          <>
            <ShortcutInput
              shortcutId="clip_buffer"
              descriptionMode={descriptionMode}
              grouped={grouped}
            />
            <div
              className={`flex items-center justify-between ${grouped ? "px-4 py-2" : "py-2"}`}
            >
              <div className="flex flex-col">
                <span className="text-sm font-medium text-foreground">
                  {t("settings.debug.ringBuffer.duration.title")}
                </span>
              </div>
              <div className="flex items-center gap-2">
                <input
                  type="range"
                  min={1}
                  max={30}
                  value={duration}
                  onChange={(e) =>
                    updateSetting(
                      "ring_buffer_duration_minutes",
                      parseInt(e.target.value, 10),
                    )
                  }
                  className="w-32"
                />
                <span className="text-sm text-muted-foreground w-12 text-right">
                  {t("settings.debug.ringBuffer.duration.minutes", {
                    count: duration,
                  })}
                </span>
              </div>
            </div>
            {isLinux && (
              <ToggleSwitch
                checked={systemAudio}
                onChange={(val) =>
                  updateSetting("ring_buffer_system_audio", val)
                }
                isUpdating={isUpdating("ring_buffer_system_audio")}
                label={t("settings.debug.ringBuffer.systemAudio.label")}
                description={t(
                  "settings.debug.ringBuffer.systemAudio.description",
                )}
                descriptionMode={descriptionMode}
                grouped={grouped}
              />
            )}
          </>
        )}
      </>
    );
  },
);

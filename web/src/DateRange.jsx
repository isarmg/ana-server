import { useEffect, useState } from "react";
import { dateParts, validateDateParts } from "./calendar.js";
import { useApp } from "./runtime.jsx";

const fields = [
  { name: "year", width: 4, label: ["年", "Year"] },
  { name: "month", width: 2, label: ["月", "Month"] },
  { name: "day", width: 2, label: ["日", "Day"] },
];

export function DateRange({ id, value, onApply, onValidityChange }) {
  const { t } = useApp();
  const start = value?.start ?? "";
  const end = value?.end ?? "";
  const [draft, setDraft] = useState(() => [dateParts(start), dateParts(end)]);
  const [editing, setEditing] = useState(false);

  useEffect(() => {
    setDraft([dateParts(start), dateParts(end)]);
    setEditing(false);
  }, [start, end]);

  const dates = draft.map(validateDateParts);
  const complete = dates.every(({ date }) => date !== null);
  const reversed = complete && dates[0].date > dates[1].date;
  const valid = complete && !reversed;
  const errorVisible = editing && !valid;
  useEffect(() => onValidityChange(valid), [valid, onValidityChange]);

  function update(endpoint, field, value) {
    setDraft(current => current.map((parts, index) => index === endpoint
      ? parts.map((part, position) => position === field ? value : part)
      : parts));
    setEditing(true);
  }

  function handleKeyDown(event) {
    if (event.key !== "Enter" || event.nativeEvent.isComposing) return;
    event.preventDefault();
    setEditing(true);
    if (!valid) return;
    const [start, end] = dates.map(({ date }) => date);
    setDraft([dateParts(start), dateParts(end)]);
    setEditing(false);
    onApply({ start, end });
  }

  return (
    <div className="xcss-date-range" id={id}>
      <div className="xcss-date-range-fields" role="group" aria-label={t("日期范围", "Date range")}>
        {["start", "end"].map((endpoint, group) => (
          <span key={endpoint} className="xcss-date-range-endpoint">
            {group === 1 && <span className="xcss-date-range-separator" aria-hidden="true">-</span>}
            {fields.map(({ name, width, label }, index) => (
              <span key={name} className="xcss-date-range-part">
                {index > 0 && <span className="xcss-date-range-separator" aria-hidden="true">/</span>}
                <input
                  id={`${id}-${endpoint}-${name}`}
                  className="xcss-date-range-number"
                  type="text"
                  inputMode="numeric"
                  autoComplete="off"
                  spellCheck={false}
                  size={width}
                  maxLength={width}
                  value={draft[group][index]}
                  aria-label={`${group === 0 ? t("开始日期", "Start date") : t("结束日期", "End date")} ${t(...label)}`}
                  aria-invalid={errorVisible && (reversed || dates[group].invalid[index]) ? true : undefined}
                  aria-describedby={errorVisible ? `${id}-error` : undefined}
                  onChange={event => update(group, index, event.target.value)}
                  onKeyDown={handleKeyDown}
                />
              </span>
            ))}
          </span>
        ))}
      </div>
      {errorVisible && (
        <p id={`${id}-error`} className="xcss-date-range-error" role="alert">
          {reversed
            ? t("结束日期不能早于开始日期。", "The end date must not precede the start date.")
            : t("请输入有效的年月日。", "Enter a valid year, month and day.")}
        </p>
      )}
    </div>
  );
}

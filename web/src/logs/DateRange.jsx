import { useState } from "react";
import { dateParts, validateDateParts } from "./calendar.js";
import { useApp } from "../app/runtime.jsx";

const fields = [
  { name: "year", width: 4, label: ["年", "Year"] },
  { name: "month", width: 2, label: ["月", "Month"] },
  { name: "day", width: 2, label: ["日", "Day"] },
];

export function DateRange({ id, value, label, submitLabel, onApply, children }) {
  const { t } = useApp();
  const [draft, setDraft] = useState(null);
  const displayed = draft ?? [dateParts(value?.start ?? ""), dateParts(value?.end ?? "")];

  const dates = displayed.map(validateDateParts);
  const complete = dates.every(({ date }) => date !== null);
  const reversed = complete && dates[0].date > dates[1].date;
  const valid = complete && !reversed;
  const errorVisible = draft !== null && !valid;

  function update(endpoint, field, value) {
    setDraft(current => (current ?? displayed).map((parts, index) => index === endpoint
      ? parts.map((part, position) => position === field ? value : part)
      : parts));
  }

  function submit(event) {
    event.preventDefault();
    if (!valid) return;
    const [start, end] = dates.map(({ date }) => date);
    setDraft(null);
    onApply({ start, end });
  }

  return (
    <form className="xcss-log-date-controls" onSubmit={submit}>
      <label htmlFor={`${id}-start-year`}>{label}</label>
      <div className="xcss-actions">
        {children}
        <button className="xcss-button" type="submit" disabled={!valid}>{submitLabel}</button>
      </div>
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
                    value={displayed[group][index]}
                    aria-label={`${group === 0 ? t("开始日期", "Start date") : t("结束日期", "End date")} ${t(...label)}`}
                    aria-invalid={errorVisible && (reversed || dates[group].invalid[index]) ? true : undefined}
                    aria-describedby={errorVisible ? `${id}-error` : undefined}
                    onChange={event => update(group, index, event.target.value)}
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
    </form>
  );
}

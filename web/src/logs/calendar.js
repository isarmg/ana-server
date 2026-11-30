const dateWidths = { year: 4, month: 2, day: 2 };
export const dateFields = Object.entries(dateWidths);

export function dateParts(value) {
  const parts = value.split("-");
  return dateFields.map(([name], index) => {
    const part = parts[index] ?? "";
    if (name === "year") return part;
    return /^[0-9]+$/.test(part) ? String(Number(part)) : "";
  });
}

function dateNumber(value, width, maximum) {
  if (!/^[0-9]+$/.test(value) || value.length > width) return null;
  const number = Number(value);
  return number >= 1 && number <= maximum ? number : null;
}

export function validateDateParts([yearPart, monthPart, dayPart]) {
  const year = dateNumber(yearPart, dateWidths.year, 9999);
  const month = dateNumber(monthPart, dateWidths.month, 12);
  let maximumDay = 31;
  if (year !== null && month === 2) {
    const leap = year % 4 === 0 && (year % 100 !== 0 || year % 400 === 0);
    maximumDay = leap ? 29 : 28;
  } else if ([4, 6, 9, 11].includes(month)) {
    maximumDay = 30;
  }
  const day = dateNumber(dayPart, dateWidths.day, maximumDay);
  const numbers = { year, month, day };
  const invalid = dateFields.map(([name]) => numbers[name] === null);
  const date = invalid.some(Boolean) ? null
    : dateFields.map(([name, width]) => String(numbers[name]).padStart(width, "0")).join("-");
  return { date, invalid };
}

export function parseCalendarDate(value) {
  if (typeof value !== "string") return null;
  const { date } = validateDateParts(dateParts(value));
  return date === value ? date : null;
}

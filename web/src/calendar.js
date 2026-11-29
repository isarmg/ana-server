export function dateParts(value) {
  const [year = "", month = "", day = ""] = value.split("-");
  const unpad = part => /^[0-9]+$/.test(part) ? String(Number(part)) : "";
  return [year, unpad(month), unpad(day)];
}

function dateNumber(value, width, maximum) {
  if (!/^[0-9]+$/.test(value) || value.length > width) return null;
  const number = Number(value);
  return number >= 1 && number <= maximum ? number : null;
}

export function validateDateParts([yearPart, monthPart, dayPart]) {
  const year = dateNumber(yearPart, 4, 9999);
  const month = dateNumber(monthPart, 2, 12);
  let maximumDay = 31;
  if (year !== null && month === 2) {
    const leap = year % 4 === 0 && (year % 100 !== 0 || year % 400 === 0);
    maximumDay = leap ? 29 : 28;
  } else if ([4, 6, 9, 11].includes(month)) {
    maximumDay = 30;
  }
  const day = dateNumber(dayPart, 2, maximumDay);
  const invalid = [year === null, month === null, day === null];
  const date = invalid.some(Boolean) ? null
    : [year, month, day].map((number, index) => String(number).padStart(index === 0 ? 4 : 2, "0")).join("-");
  return { date, invalid };
}

export function parseCalendarDate(value) {
  if (typeof value !== "string") return null;
  const { date } = validateDateParts(dateParts(value));
  return date === value ? date : null;
}

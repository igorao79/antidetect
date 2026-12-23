/** A country in the given language, or its code where no name is known. */
export function countryName(language: string, code: string): string {
  try {
    return (
      new Intl.DisplayNames([language], { type: "region" }).of(code) ?? code
    );
  } catch {
    return code;
  }
}

/** The name people gave a module, else its id. */
export const nameOf = (names: Readonly<Record<string, string>> | undefined, module: string): string => names?.[module] ?? module;

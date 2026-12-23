/**
 * Where the exported file may go. It holds proxy passwords and cookies, so a
 * git repository, from which it could be published, is refused.
 */

import { lstat, realpath } from "node:fs/promises";
import { dirname, join, resolve } from "node:path";

const isMissing = (error) =>
  error.code === "ENOENT" || error.code === "ENOTDIR";

async function exists(path) {
  try {
    await lstat(path);
    return true;
  } catch (error) {
    if (isMissing(error)) return false;
    throw error;
  }
}

/** The git repository a folder is in, or null. */
async function repositoryOf(folder) {
  // A worktree has a file there instead of a folder.
  if (await exists(join(folder, ".git"))) return folder;
  const parent = dirname(folder);
  return parent === folder ? null : repositoryOf(parent);
}

/** Why nothing may be written to `path`, or null when it may. */
export async function refusalFor(path, { allowInRepo = false } = {}) {
  const folder = dirname(resolve(path));
  let real;
  try {
    real = await realpath(folder);
  } catch (error) {
    if (!isMissing(error)) throw error;
    return `Папки ${folder} нет. Создайте её или укажите другую.`;
  }
  const repository = allowInRepo ? null : await repositoryOf(real);
  if (!repository) return null;
  return `Папка ${folder} лежит в репозитории git (${repository}). В файле будут пароли прокси и cookie, а из репозитория они могут попасть в интернет. Укажите папку вне проекта, например Рабочий стол. Если файл нужен именно здесь, добавьте --allow-in-repo.`;
}

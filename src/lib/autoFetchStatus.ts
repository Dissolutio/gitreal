import type { JobFinishedEvent } from "./snackbar";

export interface AutoFetchUiState {
  fetchingRepoIds: string[];
  warnings: Record<string, string>;
}

export function beginBackgroundFetch(state: AutoFetchUiState, repoId: string): AutoFetchUiState {
  return {
    ...state,
    fetchingRepoIds: [...new Set([...state.fetchingRepoIds, repoId])],
  };
}

export function finishFetch(state: AutoFetchUiState, event: JobFinishedEvent): AutoFetchUiState {
  const fetchingRepoIds = event.background
    ? state.fetchingRepoIds.filter(repoId => repoId !== event.repo_id)
    : state.fetchingRepoIds;
  if (event.kind !== "fetch") return { ...state, fetchingRepoIds };

  const warnings = { ...state.warnings };
  if (event.ok || event.background) {
    if (event.ok) delete warnings[event.repo_id];
    else warnings[event.repo_id] = event.message;
  }
  return { fetchingRepoIds, warnings };
}

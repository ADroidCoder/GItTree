<script lang="ts">
  import { onMount, tick } from "svelte";
  import { api, type SquashPlan, type SquashSelection } from "../lib/api";
  import { t } from "../lib/i18n";
  import { errorText, type RepoTab } from "../lib/store.svelte";

  let { tab, selection, onClose }: {
    tab: RepoTab;
    selection: SquashSelection;
    onClose: () => void;
  } = $props();

  let modal: HTMLDialogElement;
  let titleField = $state<HTMLTextAreaElement>();
  let plan = $state<SquashPlan>();
  let error = $state("");
  let summary = $state("");
  let description = $state("");
  let confirmed = $state(false);
  const ready = $derived(plan && !tab.busy && !!summary.trim() && (!plan.pushed || confirmed));

  onMount(() => {
    modal.showModal();
    api.squashPlan(tab.id, selection).then(async (preview) => {
      plan = preview;
      const [first, ...rest] = preview.commits;
      const [title, ...body] = first.message.split("\n");
      summary = title;
      description = [body.join("\n").trim(), ...rest.map((c) => c.message)].filter(Boolean).join("\n\n");
      await tick();
      titleField?.focus();
    }).catch((e) => (error = errorText(e)));
  });

  async function squash() {
    if (!plan || !ready) return;
    const message = [summary.trim(), description.trim()].filter(Boolean).join("\n\n");
    const op = { op: "squash_commits" as const, selection, message, pushed_confirmed: confirmed };
    const target = tab;
    const later = plan.later;
    onClose();
    if (await target.run(op, t("正在合并所选提交…"))) {
      target.picked = [];
      const head = target.repo?.head;
      if (!head?.oid) return;
      if (later) {
        // 从合并后的分支顶端回溯，图中可能夹着其他分支的提交。
        const commits = await api.rebasePlan(target.id, `${head.oid}~${later}`).catch(() => []);
        if (commits.length === later + 1) {
          const oid = commits[0].oid;
          target.showCommit(oid, await api.rowOf(target.id, oid).catch(() => null));
          return;
        }
      }
      target.showCommit(head.oid, head.row);
    }
  }
</script>

<dialog bind:this={modal} onclose={onClose} aria-labelledby="squash-title">
  <h2 id="squash-title">{t("合并所选提交")} · {selection.branch}</h2>
  {#if error}
    <p class="warning" role="alert">{error}</p>
  {:else if plan}
    <p>{t("将以下 {0} 个提交合并为一条，按从旧到新的顺序列出。", plan.commits.length)}</p>
    <div class="list">
      {#each plan.commits as c (c.oid)}
        <div class="row" title={c.message}>
          <code>{c.oid.slice(0, 7)}</code>
          <span>{c.summary}</span>
        </div>
      {/each}
    </div>
    <label>
      {t("提交标题（必填）")}
      <textarea bind:this={titleField} bind:value={summary} rows="2" wrap="soft"></textarea>
    </label>
    <label>
      {t("详细描述（可选）")}
      <textarea bind:value={description} rows="5" wrap="soft"></textarea>
    </label>
    <p>{t("此操作会改写当前分支的历史。")}
      {#if plan.later}
        {t("后续 {0} 个提交将保留，哈希会改变。", plan.later)}
      {/if}
    </p>
    {#if plan.pushed}
      <label class="warning check">
        <input type="checkbox" bind:checked={confirmed} />
        {t("部分或全部提交已推送。更新远程分支可能需要强制推送，并影响协作者。我确认改写本地历史。")}
      </label>
    {/if}
  {:else}
    <p role="status">{t("加载中…")}</p>
  {/if}
  <div class="buttons">
    <button onclick={onClose}>{error ? t("关闭") : t("取消")}</button>
    {#if !error}
      <button class={plan?.pushed ? "danger-solid" : "primary"} disabled={!ready} onclick={squash}>{t("合并为一条提交")}</button>
    {/if}
  </div>
</dialog>

<style>
  dialog {
    width: min(560px, calc(100vw - 32px));
    max-height: 90vh;
    padding: 18px 20px;
    background: var(--bg-menu);
    color: var(--text);
    border: 1px solid var(--border);
    border-radius: 10px;
    box-shadow: var(--shadow);
    overflow-wrap: anywhere;
  }
  dialog::backdrop { background: rgba(0, 0, 0, 0.45); }
  h2 { margin: 0; font-size: 15px; }
  p, .check { color: var(--text-dim); line-height: 1.5; }
  .list {
    max-height: 20vh;
    overflow: auto;
    border: 1px solid var(--border);
    border-radius: 5px;
  }
  .row, .buttons, .check { display: flex; gap: 8px; }
  .row { align-items: center; padding: 5px 9px; }
  code { font: 12px var(--mono); color: var(--text-dim); }
  .row span { overflow: hidden; white-space: nowrap; text-overflow: ellipsis; }
  label { display: block; margin-top: 12px; }
  textarea { display: block; width: 100%; margin-top: 5px; resize: vertical; }
  .warning { color: var(--warn); white-space: pre-wrap; }
  .check { align-items: flex-start; }
  .buttons { justify-content: flex-end; margin-top: 16px; }
</style>

/** Read only an explicit text selection. A saved transcript is never a
 * truncated prefix or a lossy UTF-8 reconstruction of a binary file. */
export async function readMeetingText(file: File): Promise<string> {
  if (!/\.(txt|md)$/i.test(file.name)) throw new Error("请选择 .txt 或 .md 格式的转写文件")
  const limit = 80_000
  if (file.size > limit * 4) throw new Error("文件超过 8 万字，请拆分后导入")
  const bytes = await file.arrayBuffer()
  let body: string
  try {
    body = new TextDecoder("utf-8", { fatal: true }).decode(bytes)
  } catch {
    throw new Error("无法读取转写文件，请另存为 UTF-8 文本")
  }
  if (!body.trim()) throw new Error("文件为空")
  if (body.length > limit) throw new Error("文件超过 8 万字，请拆分后导入")
  if (Array.from(body).some(c => {
    const n = c.charCodeAt(0)
    return (n < 32 && c !== "\n" && c !== "\r" && c !== "\t") || (n >= 127 && n <= 159)
  })) throw new Error("文件包含非文本内容，请检查后重试")
  return body
}

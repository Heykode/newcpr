// Based on ranxi2001/sub2api bf782999, with the user's no-search/tool instruction.
export const CANDY_PROMPT = `禁止联网搜索或调用工具，回答我：在一个黑色的袋子里放有三种口味的糖果，每种糖果有两种不同的形状（圆形和五角星形，不同的形状靠手感可以分辨）。现已知不同口味的糖和不同形状的数量统计如下表。参赛者需要在活动前决定摸出的糖果数目，那么，最少取出多少个糖果才能保证手中同时拥有不同形状的苹果味和桃子味的糖？（同时手中有圆形苹果味匹配五角星桃子味糖果，或者有圆形桃子味匹配五角星苹果味糖果都满足要求）

苹果味 桃子味 西瓜味
圆形 7 9 8
五角星形 7 6 4`

export const CANDY_REFERENCE_ANSWER = '21'

export const DEFAULT_JUDGE_PROMPT = '只比较两个值：reference_answer（参考值）与 candidate_answer（候选值）。数值相同或语义等价返回 correct，明确不同返回 incorrect，无法确定返回 unknown。忽略单位、标点和措辞差异，不要引用或推测题目内容。'

// Opt-in question pairs; never replace stored rules or state-probe settings.
export const QUESTION_PRESETS = [
  {
    id: 'blind-candy',
    label: '盲抽糖果（条件明确）',
    prompt: '禁止联网搜索或调用工具。在黑袋中有圆形苹果糖7颗、圆形桃子糖9颗、圆形西瓜糖8颗、星形苹果糖7颗、星形桃子糖6颗、星形西瓜糖4颗。每次随机取出一颗且不放回，取之前不能看、摸选或筛选形状和口味。至少取出几颗，才能保证出现一颗苹果糖和一颗桃子糖，且这两颗形状不同？可以简要推理，最后单独一行写 FINAL_ANSWER=数字。',
    referenceAnswer: '29',
  },
  {
    id: 'clock-angle',
    label: '时钟夹角',
    prompt: '禁止联网搜索或调用工具。标准连续走动的指针钟在3点15分时，时针与分针之间较小的夹角是多少度？可以简要推理，最后单独一行写 FINAL_ANSWER=数字。',
    referenceAnswer: '7.5',
  },
  {
    id: 'percent-change',
    label: '连续百分比',
    prompt: '禁止联网搜索或调用工具。一件商品原价100元，先涨价20%，再按涨价后的价格降价20%。现价是多少元？可以简要推理，最后单独一行写 FINAL_ANSWER=数字。',
    referenceAnswer: '96',
  },
] as const

export const FINAL_ANSWER_JUDGE_PROMPT = '只比较参考值 reference_answer 与候选回答 candidate_answer 的最终答案。候选应含且仅含一行 FINAL_ANSWER=值；提取该行比较数值或语义，忽略推理过程中的其他数字。唯一最终答案等价返回 correct，明确不同返回 incorrect，缺失或出现多个矛盾最终答案返回 unknown。不要重新解题，不用耗时判定答案质量。'

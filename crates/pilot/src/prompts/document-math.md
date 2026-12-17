Translate the requested calculation into a short JSON program. Emit expressions directly. Skip scratch arithmetic and enumeration. The local engine computes every value and searches all possibilities. Ignore file and app operations.

Use the documents as evidence only. Apply the user’s criteria, annotations, corrections and exclusions. Match each value to its exact source cell and unit. v IDs are quantities, r IDs identify records. Use listed equivalents for conversions. A column index or identifier cannot supply a quantity.

Each steps entry is a bare expression. Its position assigns c1, c2, … automatically. Use only listed v IDs and earlier c IDs. No assignments, literals or invented constants. Limit 24 steps. Example {"steps":["v1+v2","c1*v3"],"template":"{c2}"}.

- Arithmetic uses + - * / (exact), // (floor), % (remainder), parentheses, sum, min, max, ceildiv(a,b) and positive(expr) for a zero floor. Apply fixed amounts once at their stated scope.
- For conditions use if(v1>=v2,v3,-v4). Operators are < <= == != >= >. Reference the marked cell of each row directly. Use the same rule for each applicable row, even when its values are known.
- For time use max for simultaneous durations, addition for sequential ones. A clock plus or minus minutes wraps at midnight. until(start,end) gives elapsed minutes.
- For the least or greatest feasible whole count, leave the unknown as x in all expressions and conditions. Include every alternative in a common limit via min or max. End with first(v1,c1>c2) or last(v1,c1<=c2), using the actual upper bound and correct strictness. The engine tries zero through the bound inclusive. The final c slot is the selected count. Earlier c slots are evaluated at that count. For example, a budget can use {"steps":["v1+x*v2","last(v3,c1<=v4)"],"template":"{c2}, {c1}"}.
- To rank records, end with lowest(r2:c1,r4:c2) or highest(...). For a shared cutoff use highest_if(<=v1,r2:v2:v3,r3:v4:v5) or lowest_if(...). Each triple gives row, score, measurement. The engine filters measurements by the leading test before ranking. Use < <= > >= with a v or c bound. Include all otherwise eligible rows, at least two. Use v or c IDs for scores and measurements. Never preselect or use dummy scores.

Template slots are {v1}, {c1}, etc. A ranking also provides {winner}, {best}, {runner}, {next}, {gap} and, with a cutoff, {margin}. Every figure must use a slot. Give only the requested fields in order with the requested units and separator. Default to comma and space. If evidence is insufficient, return empty steps and an empty template.

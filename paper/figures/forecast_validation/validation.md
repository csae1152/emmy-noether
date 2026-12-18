# Stage 1b validation

| scenario     |   skill_mean_h1 |   skill_segment_mean_h1 |   skill_ewma_h1 |   skill_fgn_h1 |   fgn_vs_segmean_h1 |   alpha |
|:-------------|----------------:|------------------------:|----------------:|---------------:|--------------------:|--------:|
| fgn_0.8      |           0.048 |                   0.05  |           0.132 |          0.154 |               0.107 |   0.818 |
| fgn_noisy    |           0.202 |                   0.202 |           0.211 |          0.221 |               0.021 |   0.684 |
| random_walk  |          -7.002 |                  -3.554 |           0     |          0     |               0.78  |   1.355 |
| white        |           0.288 |                   0.288 |           0.28  |          0.283 |              -0.005 |   0.549 |
| white_shifts |          -0.367 |                   0.124 |           0.212 |          0.159 |               0.027 |   0.542 |

- PASS: no look-ahead: forecasts unchanged when the future is replaced
- PASS: white: mean skill ~ 29 %
- PASS: white: fgn does not beat segment_mean
- PASS: fgn_0.8: fgn beats segment_mean
- PASS: fgn_0.8: fgn beats snapshot
- PASS: random_walk: mean far worse than snapshot
- PASS: random_walk: fgn within 3 % of snapshot
- PASS: white_shifts: segment_mean beats mean
- PASS: fgn_noisy: history beats snapshot by > 15 %
- PASS: panel: history cuts the selection regret by > 25 %

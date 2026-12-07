| filter | exec | in-DB ms | clips access path | rows | buffers (Limit node) | plan |
|---|---|---|---|---|---|---|
| newest | 1 | 0.891 | Index Scan using clips_queue_created_idx on clips c | 51 | shared hit=88 read=54 | custom |
| newest | 2 | 0.603 | Index Scan using clips_queue_created_idx on clips c | 51 | shared hit=142 | custom |
| newest | 3 | 0.751 | Index Scan using clips_queue_created_idx on clips c | 51 | shared hit=142 | custom |
| newest | 4 | 0.522 | Index Scan using clips_queue_created_idx on clips c | 51 | shared hit=142 | custom |
| newest | 5 | 0.540 | Index Scan using clips_queue_created_idx on clips c | 51 | shared hit=142 | custom |
| newest | 6 | 0.455 | Index Scan using clips_queue_created_idx on clips c | 51 | shared hit=142 | custom |
| newest | 7 | 0.510 | Index Scan using clips_queue_created_idx on clips c | 51 | shared hit=142 | custom |
| newest | 8 | 0.523 | Index Scan using clips_queue_created_idx on clips c | 51 | shared hit=142 | custom |
| tournament-match | 1 | 15.523 | Index Scan using clips_queue_created_idx on clips c | 51 | shared hit=345 read=2081 | custom |
| tournament-match | 2 | 3.931 | Index Scan using clips_queue_created_idx on clips c | 51 | shared hit=2426 | custom |
| tournament-match | 3 | 3.468 | Index Scan using clips_queue_created_idx on clips c | 51 | shared hit=2426 | custom |
| tournament-match | 4 | 3.421 | Index Scan using clips_queue_created_idx on clips c | 51 | shared hit=2426 | custom |
| tournament-match | 5 | 3.346 | Index Scan using clips_queue_created_idx on clips c | 51 | shared hit=2426 | custom |
| tournament-match | 6 | 3.522 | Index Scan using clips_queue_created_idx on clips c | 51 | shared hit=2426 | custom |
| tournament-match | 7 | 3.323 | Index Scan using clips_queue_created_idx on clips c | 51 | shared hit=2426 | custom |
| tournament-match | 8 | 4.974 | Index Scan using clips_queue_created_idx on clips c | 51 | shared hit=2426 | custom |
| tournament-nomatch | 1 | 0.067 | Bitmap Index Scan on clips_tournament_name_trgm_idx | 0 | shared hit=19 read=2 | custom |
| tournament-nomatch | 2 | 0.054 | Bitmap Index Scan on clips_tournament_name_trgm_idx | 0 | shared hit=21 | custom |
| tournament-nomatch | 3 | 0.033 | Bitmap Index Scan on clips_tournament_name_trgm_idx | 0 | shared hit=18 | custom |
| tournament-nomatch | 4 | 0.030 | Bitmap Index Scan on clips_tournament_name_trgm_idx | 0 | shared hit=18 | custom |
| tournament-nomatch | 5 | 0.059 | Bitmap Index Scan on clips_tournament_name_trgm_idx | 0 | shared hit=18 | custom |
| tournament-nomatch | 6 | 0.034 | Bitmap Index Scan on clips_tournament_name_trgm_idx | 0 | shared hit=18 | custom |
| tournament-nomatch | 7 | 0.029 | Bitmap Index Scan on clips_tournament_name_trgm_idx | 0 | shared hit=18 | custom |
| tournament-nomatch | 8 | 0.025 | Bitmap Index Scan on clips_tournament_name_trgm_idx | 0 | shared hit=18 | custom |
| team-match | 1 | 3.774 | Index Scan using clips_queue_created_idx on clips c | 51 | shared hit=1259 | custom |
| team-match | 2 | 3.376 | Index Scan using clips_queue_created_idx on clips c | 51 | shared hit=1259 | custom |
| team-match | 3 | 3.546 | Index Scan using clips_queue_created_idx on clips c | 51 | shared hit=1259 | custom |
| team-match | 4 | 3.353 | Index Scan using clips_queue_created_idx on clips c | 51 | shared hit=1259 | custom |
| team-match | 5 | 4.769 | Index Scan using clips_queue_created_idx on clips c | 51 | shared hit=1259 | custom |
| team-match | 6 | 4.495 | Index Scan using clips_queue_created_idx on clips c | 51 | shared hit=1259 | custom |
| team-match | 7 | 4.910 | Index Scan using clips_queue_created_idx on clips c | 51 | shared hit=1259 | custom |
| team-match | 8 | 4.938 | Index Scan using clips_queue_created_idx on clips c | 51 | shared hit=1259 | custom |
| team-nomatch | 1 | 0.156 | Bitmap Index Scan on clips_team_names_trgm_idx | 0 | shared hit=18 read=2 | custom |
| team-nomatch | 2 | 0.073 | Bitmap Index Scan on clips_team_names_trgm_idx | 0 | shared hit=20 | custom |
| team-nomatch | 3 | 0.070 | Bitmap Index Scan on clips_team_names_trgm_idx | 0 | shared hit=20 | custom |
| team-nomatch | 4 | 0.067 | Bitmap Index Scan on clips_team_names_trgm_idx | 0 | shared hit=20 | custom |
| team-nomatch | 5 | 0.066 | Bitmap Index Scan on clips_team_names_trgm_idx | 0 | shared hit=20 | custom |
| team-nomatch | 6 | 0.066 | Bitmap Index Scan on clips_team_names_trgm_idx | 0 | shared hit=20 | custom |
| team-nomatch | 7 | 0.066 | Bitmap Index Scan on clips_team_names_trgm_idx | 0 | shared hit=20 | custom |
| team-nomatch | 8 | 0.067 | Bitmap Index Scan on clips_team_names_trgm_idx | 0 | shared hit=20 | custom |
| player-match | 1 | 2.484 | Index Scan using clips_queue_created_idx on clips c | 51 | shared hit=1380 | custom |
| player-match | 2 | 2.421 | Index Scan using clips_queue_created_idx on clips c | 51 | shared hit=1380 | custom |
| player-match | 3 | 2.495 | Index Scan using clips_queue_created_idx on clips c | 51 | shared hit=1380 | custom |
| player-match | 4 | 2.582 | Index Scan using clips_queue_created_idx on clips c | 51 | shared hit=1380 | custom |
| player-match | 5 | 2.552 | Index Scan using clips_queue_created_idx on clips c | 51 | shared hit=1380 | custom |
| player-match | 6 | 2.572 | Index Scan using clips_queue_created_idx on clips c | 51 | shared hit=1380 | custom |
| player-match | 7 | 3.278 | Index Scan using clips_queue_created_idx on clips c | 51 | shared hit=1380 | custom |
| player-match | 8 | 3.219 | Index Scan using clips_queue_created_idx on clips c | 51 | shared hit=1380 | custom |
| player-nomatch | 1 | 0.128 | Bitmap Index Scan on clips_owner_created_idx | 0 | shared hit=3 | custom |
| player-nomatch | 2 | 0.136 | Bitmap Index Scan on clips_owner_created_idx | 0 | shared hit=3 | custom |
| player-nomatch | 3 | 0.133 | Bitmap Index Scan on clips_owner_created_idx | 0 | shared hit=3 | custom |
| player-nomatch | 4 | 0.134 | Bitmap Index Scan on clips_owner_created_idx | 0 | shared hit=3 | custom |
| player-nomatch | 5 | 0.102 | Bitmap Index Scan on clips_owner_created_idx | 0 | shared hit=3 | custom |
| player-nomatch | 6 | 0.133 | Bitmap Index Scan on clips_owner_created_idx | 0 | shared hit=3 | custom |
| player-nomatch | 7 | 0.083 | Bitmap Index Scan on clips_owner_created_idx | 0 | shared hit=3 | custom |
| player-nomatch | 8 | 0.134 | Bitmap Index Scan on clips_owner_created_idx | 0 | shared hit=3 | custom |

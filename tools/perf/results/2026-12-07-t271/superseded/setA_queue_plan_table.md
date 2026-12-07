| filter | exec | in-DB ms | clips access path | rows | buffers (Limit node) | plan |
|---|---|---|---|---|---|---|
| newest | 1 | 0.894 | Index Scan using clips_queue_created_idx on clips c | 51 | shared hit=96 read=46 | custom |
| newest | 2 | 0.624 | Index Scan using clips_queue_created_idx on clips c | 51 | shared hit=142 | custom |
| newest | 3 | 0.566 | Index Scan using clips_queue_created_idx on clips c | 51 | shared hit=142 | custom |
| newest | 4 | 0.589 | Index Scan using clips_queue_created_idx on clips c | 51 | shared hit=142 | custom |
| newest | 5 | 0.661 | Index Scan using clips_queue_created_idx on clips c | 51 | shared hit=142 | custom |
| newest | 6 | 0.672 | Index Scan using clips_queue_created_idx on clips c | 51 | shared hit=142 | custom |
| newest | 7 | 0.558 | Index Scan using clips_queue_created_idx on clips c | 51 | shared hit=142 | custom |
| newest | 8 | 0.564 | Index Scan using clips_queue_created_idx on clips c | 51 | shared hit=142 | custom |
| tournament-match | 1 | 4.408 | Index Scan using clips_queue_created_idx on clips c | 51 | shared hit=1726 read=6 | custom |
| tournament-match | 2 | 4.243 | Index Scan using clips_queue_created_idx on clips c | 51 | shared hit=1732 | custom |
| tournament-match | 3 | 3.514 | Index Scan using clips_queue_created_idx on clips c | 51 | shared hit=1732 | custom |
| tournament-match | 4 | 3.804 | Index Scan using clips_queue_created_idx on clips c | 51 | shared hit=1732 | custom |
| tournament-match | 5 | 3.140 | Index Scan using clips_queue_created_idx on clips c | 51 | shared hit=1732 | custom |
| tournament-match | 6 | 3.494 | Index Scan using clips_queue_created_idx on clips c | 51 | shared hit=1732 | custom |
| tournament-match | 7 | 4.251 | Index Scan using clips_queue_created_idx on clips c | 51 | shared hit=1732 | custom |
| tournament-match | 8 | 3.219 | Index Scan using clips_queue_created_idx on clips c | 51 | shared hit=1732 | custom |
| tournament-nomatch | 1 | 4.507 | Bitmap Index Scan on clips_tournament_name_trgm_idx | 0 | shared hit=18 read=189 | custom |
| tournament-nomatch | 2 | 2.423 | Bitmap Index Scan on clips_tournament_name_trgm_idx | 0 | shared hit=204 | custom |
| tournament-nomatch | 3 | 2.403 | Bitmap Index Scan on clips_tournament_name_trgm_idx | 0 | shared hit=204 | custom |
| tournament-nomatch | 4 | 2.489 | Bitmap Index Scan on clips_tournament_name_trgm_idx | 0 | shared hit=204 | custom |
| tournament-nomatch | 5 | 2.382 | Bitmap Index Scan on clips_tournament_name_trgm_idx | 0 | shared hit=204 | custom |
| tournament-nomatch | 6 | 2.305 | Bitmap Index Scan on clips_tournament_name_trgm_idx | 0 | shared hit=204 | custom |
| tournament-nomatch | 7 | 2.359 | Bitmap Index Scan on clips_tournament_name_trgm_idx | 0 | shared hit=204 | custom |
| tournament-nomatch | 8 | 2.446 | Bitmap Index Scan on clips_tournament_name_trgm_idx | 0 | shared hit=204 | custom |
| team-match | 1 | 3.692 | Index Scan using clips_queue_created_idx on clips c | 51 | shared hit=1037 | custom |
| team-match | 2 | 3.889 | Index Scan using clips_queue_created_idx on clips c | 51 | shared hit=1037 | custom |
| team-match | 3 | 3.859 | Index Scan using clips_queue_created_idx on clips c | 51 | shared hit=1037 | custom |
| team-match | 4 | 3.766 | Index Scan using clips_queue_created_idx on clips c | 51 | shared hit=1037 | custom |
| team-match | 5 | 3.895 | Index Scan using clips_queue_created_idx on clips c | 51 | shared hit=1037 | custom |
| team-match | 6 | 3.593 | Index Scan using clips_queue_created_idx on clips c | 51 | shared hit=1037 | custom |
| team-match | 7 | 4.914 | Index Scan using clips_queue_created_idx on clips c | 51 | shared hit=1037 | custom |
| team-match | 8 | 3.967 | Index Scan using clips_queue_created_idx on clips c | 51 | shared hit=1037 | custom |
| team-nomatch | 1 | 3.792 | Bitmap Index Scan on clips_team_names_trgm_idx | 0 | shared hit=18 read=231 | custom |
| team-nomatch | 2 | 3.150 | Bitmap Index Scan on clips_team_names_trgm_idx | 0 | shared hit=249 | custom |
| team-nomatch | 3 | 3.113 | Bitmap Index Scan on clips_team_names_trgm_idx | 0 | shared hit=249 | custom |
| team-nomatch | 4 | 2.739 | Bitmap Index Scan on clips_team_names_trgm_idx | 0 | shared hit=249 | custom |
| team-nomatch | 5 | 3.077 | Bitmap Index Scan on clips_team_names_trgm_idx | 0 | shared hit=249 | custom |
| team-nomatch | 6 | 3.241 | Bitmap Index Scan on clips_team_names_trgm_idx | 0 | shared hit=249 | custom |
| team-nomatch | 7 | 3.102 | Bitmap Index Scan on clips_team_names_trgm_idx | 0 | shared hit=249 | custom |
| team-nomatch | 8 | 2.776 | Bitmap Index Scan on clips_team_names_trgm_idx | 0 | shared hit=249 | custom |
| player-match | 1 | 2.381 | Index Scan using clips_queue_created_idx on clips c | 51 | shared hit=1346 | custom |
| player-match | 2 | 1.979 | Index Scan using clips_queue_created_idx on clips c | 51 | shared hit=1346 | custom |
| player-match | 3 | 2.968 | Index Scan using clips_queue_created_idx on clips c | 51 | shared hit=1346 | custom |
| player-match | 4 | 2.431 | Index Scan using clips_queue_created_idx on clips c | 51 | shared hit=1346 | custom |
| player-match | 5 | 2.239 | Index Scan using clips_queue_created_idx on clips c | 51 | shared hit=1346 | custom |
| player-match | 6 | 3.001 | Index Scan using clips_queue_created_idx on clips c | 51 | shared hit=1346 | custom |
| player-match | 7 | 1.981 | Index Scan using clips_queue_created_idx on clips c | 51 | shared hit=1346 | custom |
| player-match | 8 | 2.042 | Index Scan using clips_queue_created_idx on clips c | 51 | shared hit=1346 | custom |
| player-nomatch | 1 | 0.135 | Bitmap Index Scan on clips_owner_created_idx | 0 | shared hit=3 | custom |
| player-nomatch | 2 | 0.085 | Bitmap Index Scan on clips_owner_created_idx | 0 | shared hit=3 | custom |
| player-nomatch | 3 | 0.092 | Bitmap Index Scan on clips_owner_created_idx | 0 | shared hit=3 | custom |
| player-nomatch | 4 | 0.085 | Bitmap Index Scan on clips_owner_created_idx | 0 | shared hit=3 | custom |
| player-nomatch | 5 | 0.084 | Bitmap Index Scan on clips_owner_created_idx | 0 | shared hit=3 | custom |
| player-nomatch | 6 | 0.083 | Bitmap Index Scan on clips_owner_created_idx | 0 | shared hit=3 | custom |
| player-nomatch | 7 | 0.085 | Bitmap Index Scan on clips_owner_created_idx | 0 | shared hit=3 | custom |
| player-nomatch | 8 | 0.124 | Bitmap Index Scan on clips_owner_created_idx | 0 | shared hit=3 | custom |

-- Battle royales (B-032): the finishing rank of every leek of a fight.
-- Additive: one nullable column; fights of two-sided types keep it null.

-- Rank of each slot's leek (slot order, leek ids 1, 2, …; 1 = best, leeks alive at the end
-- share it). The AI of side 1 controls the even slots (ids 1, 3, …), side 2 the odd ones.
ALTER TABLE fights ADD COLUMN ranks smallint[];

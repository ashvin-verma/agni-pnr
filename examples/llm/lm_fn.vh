// written by lm_export.py: included inside lm_core
// ROM row of the lookup made in cycle c (= cnt[4:0]) from the context x (symbol p at x[5p +: 5])
function [9:0] lm_addr(input [4:0] c, input [19:0] x);
  case (c)
    5'd25: lm_addr = 10'd0 | {x[19], x[14] ^ x[18], x[9] ^ x[13] ^ x[17], x[4] ^ x[8] ^ x[12] ^ x[16], x[3] ^ x[7] ^ x[11] ^ x[15], x[2] ^ x[6] ^ x[10], x[1] ^ x[5], x[0]};   // symbols 0123, 256 rows
    5'd26: lm_addr = 10'd256 | {x[14], x[13], x[9] ^ x[12], x[4] ^ x[8] ^ x[11], x[3] ^ x[7] ^ x[10], x[2] ^ x[6], x[1] ^ x[5], x[0]};   // symbols 012, 256 rows
    5'd27: lm_addr = 10'd512 | {x[9], x[8], x[7], x[4] ^ x[6], x[3] ^ x[5], x[2], x[1], x[0]};   // symbols 01, 256 rows
    5'd28: lm_addr = 10'd768 | {x[19], x[14] ^ x[18], x[9] ^ x[13] ^ x[17], x[8] ^ x[12] ^ x[16], x[7] ^ x[11] ^ x[15], x[6] ^ x[10], x[5]};   // symbols 123, 128 rows
    5'd29: lm_addr = 10'd896 | {x[4], x[3], x[2], x[1], x[0]};   // symbols 0, 32 rows
    5'd30: lm_addr = 10'd928 | {x[9], x[8], x[7], x[6], x[5]};   // symbols 1, 32 rows
    5'd31: lm_addr = 10'd960 | {x[14], x[13], x[12], x[11], x[10]};   // symbols 2, 32 rows
    default: lm_addr = 10'd0;
  endcase
endfunction

// sampler noise (Gumbel quantiles in score units)
function [4:0] lm_noise(input [4:0] r);
  case (r)
    5'd0: lm_noise = 5'd0;
    5'd1: lm_noise = 5'd1;
    5'd2: lm_noise = 5'd2;
    5'd3: lm_noise = 5'd2;
    5'd4: lm_noise = 5'd3;
    5'd5: lm_noise = 5'd3;
    5'd6: lm_noise = 5'd4;
    5'd7: lm_noise = 5'd4;
    5'd8: lm_noise = 5'd4;
    5'd9: lm_noise = 5'd5;
    5'd10: lm_noise = 5'd5;
    5'd11: lm_noise = 5'd5;
    5'd12: lm_noise = 5'd6;
    5'd13: lm_noise = 5'd6;
    5'd14: lm_noise = 5'd6;
    5'd15: lm_noise = 5'd7;
    5'd16: lm_noise = 5'd7;
    5'd17: lm_noise = 5'd7;
    5'd18: lm_noise = 5'd8;
    5'd19: lm_noise = 5'd8;
    5'd20: lm_noise = 5'd8;
    5'd21: lm_noise = 5'd9;
    5'd22: lm_noise = 5'd9;
    5'd23: lm_noise = 5'd10;
    5'd24: lm_noise = 5'd10;
    5'd25: lm_noise = 5'd11;
    5'd26: lm_noise = 5'd12;
    5'd27: lm_noise = 5'd13;
    5'd28: lm_noise = 5'd14;
    5'd29: lm_noise = 5'd15;
    5'd30: lm_noise = 5'd17;
    5'd31: lm_noise = 5'd21;
  endcase
endfunction

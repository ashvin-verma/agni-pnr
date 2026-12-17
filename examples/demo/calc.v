// Demo: a calculator you can read. sum = A + B (0..30), shown in decimal on two
// 7-segment digits made of redstone lamps (docs/pads.md).
//
// Every segment is three lamps long: three output ports on one signal. The pads
// are laid out as two digits north of the levers by place.pads (calc.pads.json,
// written by gen_calc.py). Segment names: a top, b upper right, c lower right,
// d bottom, e lower left, f upper left, g middle.
module calc(
    input  [3:0] a,
    input  [3:0] b,
    // tens digit: blank for 0, then 1, 2, 3. Segment f is never lit, so it has no port.
    output [2:0] tens_a, tens_b, tens_c, tens_d, tens_e, tens_g,
    // ones digit: 0..9
    output [2:0] ones_a, ones_b, ones_c, ones_d, ones_e, ones_f, ones_g
);
    wire [4:0] sum = a + b;

    // binary to BCD
    wire [1:0] tens = (sum >= 5'd30) ? 2'd3 : (sum >= 5'd20) ? 2'd2 : (sum >= 5'd10) ? 2'd1 : 2'd0;
    wire [4:0] rest = sum - (tens == 2'd3 ? 5'd30 : tens == 2'd2 ? 5'd20 : tens == 2'd1 ? 5'd10 : 5'd0);
    wire [3:0] ones = rest[3:0];

    // digit -> segments {g, f, e, d, c, b, a}, 1 = lit
    function [6:0] seg7(input [3:0] d);
        case (d)
            4'd0: seg7 = 7'b0111111;
            4'd1: seg7 = 7'b0000110;
            4'd2: seg7 = 7'b1011011;
            4'd3: seg7 = 7'b1001111;
            4'd4: seg7 = 7'b1100110;
            4'd5: seg7 = 7'b1101101;
            4'd6: seg7 = 7'b1111101;
            4'd7: seg7 = 7'b0000111;
            4'd8: seg7 = 7'b1111111;
            4'd9: seg7 = 7'b1101111;
            default: seg7 = 7'b0000000;
        endcase
    endfunction

    wire [6:0] so = seg7(ones);
    wire [6:0] st = (tens == 2'd0) ? 7'b0000000 : seg7({2'b00, tens});

    assign ones_a = {3{so[0]}};
    assign ones_b = {3{so[1]}};
    assign ones_c = {3{so[2]}};
    assign ones_d = {3{so[3]}};
    assign ones_e = {3{so[4]}};
    assign ones_f = {3{so[5]}};
    assign ones_g = {3{so[6]}};

    assign tens_a = {3{st[0]}};
    assign tens_b = {3{st[1]}};
    assign tens_c = {3{st[2]}};
    assign tens_d = {3{st[3]}};
    assign tens_e = {3{st[4]}};
    assign tens_g = {3{st[6]}};
endmodule
